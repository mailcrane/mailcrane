//! The secure-storage interface the apps implement (Android Keystore, iOS
//! Keychain) and hand to the core at start-up.

use std::sync::{Arc, RwLock};

use mailcrane_core::secrets::{DatabaseSecrets, Secret, SecretError, SecretKey, SecretStore};

/// Secure storage, implemented in Kotlin and Swift.
///
/// Keys are plain names such as `account/1/password`. Values are the secret
/// bytes. Implementations must never log either value.
#[uniffi::export(with_foreign)]
pub trait PlatformSecretStore: Send + Sync {
    /// Store `value` under `key`, replacing any value already there.
    fn put(&self, key: String, value: Vec<u8>) -> Result<(), SecretStoreError>;
    /// The value under `key`, or `null`/`nil` if there is none.
    fn get(&self, key: String) -> Result<Option<Vec<u8>>, SecretStoreError>;
    /// Remove the value under `key`. A missing key is not an error.
    fn delete(&self, key: String) -> Result<(), SecretStoreError>;
}

/// Errors the platform store returns. They never carry a secret value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum SecretStoreError {
    /// Secure storage can't be reached right now.
    #[error("secure storage is unavailable")]
    Unavailable,
    /// The stored value can no longer be decrypted (e.g. after a restore).
    #[error("the stored secret can no longer be read")]
    Invalidated,
    /// Any other failure. `reason` must not contain a secret.
    #[error("secure storage failed: {reason}")]
    Other {
        /// What went wrong.
        reason: String,
    },
}

impl From<uniffi::UnexpectedUniFFICallbackError> for SecretStoreError {
    fn from(err: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Other {
            reason: format!("unexpected error from the app: {}", err.reason),
        }
    }
}

impl From<SecretStoreError> for SecretError {
    fn from(err: SecretStoreError) -> Self {
        match err {
            SecretStoreError::Unavailable => SecretError::Unavailable,
            SecretStoreError::Invalidated => SecretError::Invalidated,
            SecretStoreError::Other { reason } => SecretError::Other { reason },
        }
    }
}

/// Adapts the app's store to the core's [`SecretStore`] trait.
struct ForeignSecretStore(Arc<dyn PlatformSecretStore>);

impl SecretStore for ForeignSecretStore {
    fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
        // The copy handed across the FFI is owned and freed by UniFFI; it is
        // not zeroed. The app side wipes its own buffers where it can.
        Ok(self
            .0
            .put(key.as_str().to_owned(), value.expose().to_vec())?)
    }

    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        Ok(self.0.get(key.as_str().to_owned())?.map(Secret::new))
    }

    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        Ok(self.0.delete(key.as_str().to_owned())?)
    }

    fn shared(&self) -> Option<Arc<dyn SecretStore>> {
        Some(Arc::new(ForeignSecretStore(self.0.clone())))
    }
}

static SECRET_STORE: RwLock<Option<Arc<dyn SecretStore>>> = RwLock::new(None);

/// Give the core the app's secure storage. Call once at start-up, before any
/// account is used. Calling it again replaces the store.
#[uniffi::export]
pub fn install_secret_store(store: Arc<dyn PlatformSecretStore>) {
    let adapted: Arc<dyn SecretStore> = Arc::new(ForeignSecretStore(store));
    match SECRET_STORE.write() {
        Ok(mut slot) => *slot = Some(adapted),
        // A poisoned lock only means another thread panicked while holding
        // it; the slot itself is still a valid Option, so replace it.
        Err(poisoned) => *poisoned.into_inner() = Some(adapted),
    }
}

/// [`secret_store_for`] for a sync or a send, which report a
/// `SyncErrorKind` (#2347). None installed yet (a background job started
/// before the app's setup) is temporary, like no network, and never a
/// refused login.
pub(crate) fn secret_store_for_sync(
    store: &mailcrane_store::Store,
) -> Result<Arc<dyn SecretStore>, mailcrane_core::events::SyncErrorKind> {
    let installed =
        installed_store().map_err(|_| mailcrane_core::events::SyncErrorKind::Network)?;
    in_database(installed, store).map_err(|_| mailcrane_core::events::SyncErrorKind::Storage)
}

/// Held by every test that uses the process-wide slot, for its whole body
/// (#1927). Under `cargo test` the tests share one process, so without it
/// one test's store can replace another's between its install and its
/// engine call. A test with a store of its own holds it alone
/// ([`install_for_test`]); tests that only need the shared password store
/// hold it together ([`share_for_test`]), so the slow sync tests still run
/// side by side.
#[cfg(test)]
static TEST_LEASE: RwLock<()> = RwLock::new(());

#[cfg(test)]
thread_local! {
    /// Whether this thread holds the test lease. The lock isn't re-entrant: a second take on the
    /// same thread would wait forever behind a test waiting to hold it alone, so it panics
    /// instead (#1995 review).
    static HOLDS_LEASE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Marks this thread as holding the lease, or panics if it already does.
#[cfg(test)]
fn mark_lease_taken() {
    HOLDS_LEASE.with(|held| {
        assert!(
            !held.get(),
            "this test already holds the secret-store lease: take it once per test \
             (share_for_test or install_for_test, not both, and not twice)"
        );
        held.set(true);
    });
}

/// What [`install_for_test`] and [`share_for_test`] return: the slot holds
/// this test's store until it is dropped. Bind it before the engine
/// (`let _lease = ...`, never `let _ = ...`), so it is dropped after the
/// engine. A thread the engine leaves running after it is dropped (its
/// drop doesn't join them) can outlive the lease; no test reads the store
/// from one.
#[cfg(test)]
#[must_use = "the store is only this test's while the lease is held"]
pub(crate) struct SecretStoreLease {
    // Held across `.await` in async tests on purpose: that is what keeps
    // the store in the slot for the test's whole body.
    _guard: TestLeaseGuard,
}

#[cfg(test)]
impl Drop for SecretStoreLease {
    fn drop(&mut self) {
        HOLDS_LEASE.with(|held| held.set(false));
    }
}

#[cfg(test)]
#[expect(dead_code, reason = "held, never read: dropping it ends the lease")]
enum TestLeaseGuard {
    Alone(std::sync::RwLockWriteGuard<'static, ()>),
    Shared(std::sync::RwLockReadGuard<'static, ()>),
}

/// Takes the test lease alone, waiting for every other secret-store test
/// to end, then installs `store`. For a test whose store holds anything
/// but the shared passwords, or that changes or checks what is stored. A
/// test that panicked while holding the lease poisons it; that is
/// recovered, so one failure doesn't fail every later test.
#[cfg(test)]
pub(crate) fn install_for_test(store: Arc<dyn PlatformSecretStore>) -> SecretStoreLease {
    mark_lease_taken();
    let guard = TEST_LEASE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    install_secret_store(store);
    SecretStoreLease {
        _guard: TestLeaseGuard::Alone(guard),
    }
}

/// Takes the test lease alone and empties the slot, as before the app
/// calls [`install_secret_store`] (#2347).
#[cfg(test)]
pub(crate) fn uninstall_for_test() -> SecretStoreLease {
    mark_lease_taken();
    let guard = TEST_LEASE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match SECRET_STORE.write() {
        Ok(mut slot) => *slot = None,
        Err(poisoned) => *poisoned.into_inner() = None,
    }
    SecretStoreLease {
        _guard: TestLeaseGuard::Alone(guard),
    }
}

/// Shares the test lease with the other tests that call this, and installs
/// [`SharedPasswords`]: `pw` as every account's password, and nothing it
/// lets a test change. A test that needs anything else uses
/// [`install_for_test`]. Take it once per test, and never with
/// [`install_for_test`]: the lock isn't re-entrant, so a second take on
/// the same thread panics rather than waiting forever.
#[cfg(test)]
pub(crate) fn share_for_test() -> SecretStoreLease {
    static SHARED: std::sync::OnceLock<Arc<SharedPasswords>> = std::sync::OnceLock::new();
    mark_lease_taken();
    let guard = TEST_LEASE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Every holder installs the same store, so a second install changes
    // nothing for the first; it only replaces what a test alone left.
    install_secret_store(SHARED.get_or_init(Arc::default).clone());
    SecretStoreLease {
        _guard: TestLeaseGuard::Shared(guard),
    }
}

/// The store the tests sharing the lease use: `pw` for
/// `db/<database>/account/<id>/password` (every database and id, as each test's database numbers its
/// accounts from 1), nothing else. Read-only, as the tests sharing it run
/// at the same time: a change fails, so a test that makes one shows it
/// needs [`install_for_test`].
#[cfg(test)]
#[derive(Default)]
struct SharedPasswords;

#[cfg(test)]
impl SharedPasswords {
    const PASSWORD: &'static [u8] = b"pw";

    fn is_password(key: &str) -> bool {
        // Under any database's id (#437), or none (the keys before it).
        let key = key
            .strip_prefix("db/")
            .and_then(|rest| rest.split_once('/'))
            .map_or(key, |(_, rest)| rest);
        key.strip_prefix("account/")
            .and_then(|rest| rest.strip_suffix("/password"))
            .is_some_and(|id| id.parse::<i64>().is_ok())
    }

    fn read_only() -> SecretStoreError {
        SecretStoreError::Other {
            reason: "the shared test store is read-only; use install_for_test".to_owned(),
        }
    }
}

#[cfg(test)]
impl PlatformSecretStore for SharedPasswords {
    fn put(&self, key: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
        if Self::is_password(&key) && value == Self::PASSWORD {
            Ok(())
        } else {
            Err(Self::read_only())
        }
    }

    fn get(&self, key: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
        Ok(Self::is_password(&key).then(|| Self::PASSWORD.to_vec()))
    }

    fn delete(&self, key: String) -> Result<(), SecretStoreError> {
        if Self::is_password(&key) {
            Err(Self::read_only())
        } else {
            Ok(())
        }
    }
}

/// The secrets of the database at `db_path`, in the store the app
/// installed (#437): keys name that database as well as the account, so a
/// second database open in the process never reaches them. `Unavailable` if
/// the app hasn't installed one yet; `Other` if the database can't be opened.
pub(crate) fn secret_store_at(db_path: &str) -> Result<Arc<dyn SecretStore>, SecretError> {
    let installed = installed_store()?;
    let store = mailcrane_store::Store::open(db_path).map_err(|_| SecretError::Other {
        reason: "the database can't be opened".to_owned(),
    })?;
    in_database(installed, &store)
}

/// [`secret_store_at`] for a database already open.
pub(crate) fn secret_store_for(
    store: &mailcrane_store::Store,
) -> Result<Arc<dyn SecretStore>, SecretError> {
    in_database(installed_store()?, store)
}

fn in_database(
    installed: Arc<dyn SecretStore>,
    store: &mailcrane_store::Store,
) -> Result<Arc<dyn SecretStore>, SecretError> {
    Ok(Arc::new(DatabaseSecrets::for_store(installed, store)?))
}

/// The key the platform store holds `key` under for the database `store`
/// has open (#437), for tests that fill a platform store by hand.
#[cfg(test)]
pub(crate) fn platform_key(store: &mailcrane_store::Store, key: &SecretKey) -> String {
    format!(
        "db/{}/{}",
        store.database_id().expect("database id"),
        key.as_str()
    )
}

/// The store the app installed, with keys as given: only through
/// [`secret_store_at`] or [`secret_store_for`], which name the database.
fn installed_store() -> Result<Arc<dyn SecretStore>, SecretError> {
    let slot = match SECRET_STORE.read() {
        Ok(slot) => slot,
        Err(poisoned) => poisoned.into_inner(),
    };
    slot.clone().ok_or(SecretError::Unavailable)
}

/// For an OAuth account (M3-02), refreshes its access token if it's about to
/// expire, before a send is prepared. Opens and drops the store first, so
/// the future stays `Send`. Failures are left to the send to report.
pub(crate) async fn refresh_oauth(
    db_path: &str,
    secrets: &dyn mailcrane_core::secrets::SecretStore,
    account: mailcrane_store::AccountId,
) {
    use mailcrane_core::account::credentials::oauth_provider_of;
    let provider = match mailcrane_store::Store::open(db_path) {
        Ok(store) => oauth_provider_of(&store, account).ok().flatten(),
        Err(_) => None,
    };
    if let Some(provider) = provider {
        refresh_oauth_for(db_path, secrets, account, &provider, &[]).await;
    }
}

/// [`refresh_oauth`] once the provider is known. If the account was removed
/// while the refresh was out, nothing it brought is kept (#1416).
pub(crate) async fn refresh_oauth_for(
    db_path: &str,
    secrets: &dyn mailcrane_core::secrets::SecretStore,
    account: mailcrane_store::AccountId,
    provider: &mailcrane_core::oauth::OAuthProvider,
    extra_roots: &[Vec<u8>],
) {
    use mailcrane_core::account::credentials::{
        forget_if_removed, refresh_token_then, removed_check_at,
    };
    // The refresh runs the same check after its save, for when this call is
    // cancelled while it is out (#1816 review).
    let _ = refresh_token_then(
        secrets,
        &mailcrane_store::Store::scope_of(db_path),
        account,
        provider,
        extra_roots,
        std::time::Duration::from_secs(20),
        removed_check_at(db_path, account),
    )
    .await;
    // The store is opened again after the await, so the future stays `Send`.
    if let Ok(store) = mailcrane_store::Store::open(db_path) {
        forget_if_removed(&store, secrets, account);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakePlatform(Mutex<HashMap<String, Vec<u8>>>);

    impl PlatformSecretStore for FakePlatform {
        fn put(&self, key: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
            self.0
                .lock()
                .map_err(|_| SecretStoreError::Unavailable)?
                .insert(key, value);
            Ok(())
        }
        fn get(&self, key: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
            Ok(self
                .0
                .lock()
                .map_err(|_| SecretStoreError::Unavailable)?
                .get(&key)
                .cloned())
        }
        fn delete(&self, key: String) -> Result<(), SecretStoreError> {
            self.0
                .lock()
                .map_err(|_| SecretStoreError::Unavailable)?
                .remove(&key);
            Ok(())
        }
    }

    struct BrokenPlatform;

    impl PlatformSecretStore for BrokenPlatform {
        fn put(&self, _: String, _: Vec<u8>) -> Result<(), SecretStoreError> {
            Err(SecretStoreError::Invalidated)
        }
        fn get(&self, _: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
            Err(SecretStoreError::Invalidated)
        }
        fn delete(&self, _: String) -> Result<(), SecretStoreError> {
            Err(SecretStoreError::Other {
                reason: "boom".to_owned(),
            })
        }
    }

    #[test]
    fn adapter_round_trips_through_the_platform() -> Result<(), SecretError> {
        let store = ForeignSecretStore(Arc::new(FakePlatform::default()));
        let key = SecretKey::account_password(3);
        store.put(&key, &Secret::new(b"pw".to_vec()))?;
        assert_eq!(
            store.get(&key)?.map(|s| s.expose().to_vec()),
            Some(b"pw".to_vec())
        );
        store.delete(&key)?;
        assert!(store.get(&key)?.is_none());
        Ok(())
    }

    #[test]
    fn adapter_maps_platform_errors() {
        let store = ForeignSecretStore(Arc::new(BrokenPlatform));
        let key = SecretKey::account_password(3);
        assert_eq!(store.get(&key).err(), Some(SecretError::Invalidated));
        assert_eq!(
            store.delete(&key).err(),
            Some(SecretError::Other {
                reason: "boom".to_owned()
            })
        );
    }

    /// #437: two databases open in one process, each with account 1,
    /// share the app's one secure storage; neither reads, replaces or
    /// deletes the other's password or refresh token.
    #[test]
    fn databases_never_share_an_accounts_secrets() -> Result<(), Box<dyn std::error::Error>> {
        let _lease = install_for_test(Arc::new(FakePlatform::default()));
        let dir = tempfile::tempdir()?;
        let paths = [dir.path().join("a.db"), dir.path().join("b.db")];
        for path in &paths {
            mailcrane_store::Store::open(path)?;
        }
        let [a, b] = paths.map(|path| secret_store_at(&path.to_string_lossy()));
        let (a, b) = (a?, b?);
        fn read(
            store: &Arc<dyn SecretStore>,
            key: &SecretKey,
        ) -> Result<Option<Vec<u8>>, SecretError> {
            Ok(store.get(key)?.map(|s| s.expose().to_vec()))
        }
        for key in SecretKey::all_for_account(1) {
            a.put(&key, &Secret::new(b"a-secret".to_vec()))?;
            assert_eq!(read(&b, &key)?, None, "B read A's {key:?}");
            b.put(&key, &Secret::new(b"b-secret".to_vec()))?;
            assert_eq!(
                read(&a, &key)?,
                Some(b"a-secret".to_vec()),
                "B replaced A's {key:?}"
            );
            b.delete(&key)?;
            assert_eq!(
                read(&a, &key)?,
                Some(b"a-secret".to_vec()),
                "B deleted A's {key:?}"
            );
            assert_eq!(read(&b, &key)?, None);
        }
        Ok(())
    }

    #[test]
    fn installed_store_is_used() -> Result<(), SecretError> {
        let _lease = install_for_test(Arc::new(FakePlatform::default()));
        let store = installed_store()?;
        let key = SecretKey::oauth_refresh_token(4);
        store.put(&key, &Secret::new(b"t".to_vec()))?;
        assert!(store.get(&key)?.is_some());
        Ok(())
    }

    #[test]
    fn the_shared_store_gives_every_password_and_changes_nothing(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let _lease = share_for_test();
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("m.db");
        mailcrane_store::Store::open(&path)?;
        // As a database's secrets (#437), which is how the engine reads them.
        let store = secret_store_at(&path.to_string_lossy())?;
        let password = SecretKey::account_password(7);
        let token = SecretKey::oauth_refresh_token(7);
        assert_eq!(
            store.get(&password)?.map(|s| s.expose().to_vec()),
            Some(b"pw".to_vec())
        );
        assert!(store.get(&token)?.is_none());
        assert!(store.delete(&token).is_ok(), "nothing there to delete");
        assert!(store.delete(&password).is_err());
        assert!(store.put(&token, &Secret::new(b"t".to_vec())).is_err());
        assert!(store
            .put(&password, &Secret::new(b"other".to_vec()))
            .is_err());
        assert!(store.get(&token)?.is_none());
        Ok(())
    }
}
