//! Secrets kept per database in the app's one secure storage (#437).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::Duration;

use mailcrane_core::secrets::{
    delete_account_secrets, DatabaseSecrets, Secret, SecretError, SecretKey, SecretStore,
};
use mailcrane_testkit::MemorySecretStore;

type R = Result<(), SecretError>;

fn secret(value: &str) -> Secret {
    Secret::new(value.as_bytes().to_vec())
}

fn read(store: &dyn SecretStore, key: &SecretKey) -> Result<Option<Vec<u8>>, SecretError> {
    Ok(store.get(key)?.map(|s| s.expose().to_vec()))
}

/// Two databases, each with account 1: neither reads, replaces or deletes
/// the other's password or refresh token.
#[test]
fn a_database_never_reaches_anothers_secrets() -> R {
    let platform = Arc::new(MemorySecretStore::new());
    let a = DatabaseSecrets::new(platform.clone(), "iso-a".into(), false);
    let b = DatabaseSecrets::new(platform.clone(), "iso-b".into(), false);
    for key in SecretKey::all_for_account(1) {
        a.put(&key, &secret("a-secret"))?;
        assert_eq!(read(&b, &key)?, None, "B read A's {key:?}");
        b.put(&key, &secret("b-secret"))?;
        assert_eq!(read(&a, &key)?, Some(b"a-secret".to_vec()));
        b.delete(&key)?;
        assert_eq!(read(&a, &key)?, Some(b"a-secret".to_vec()));
    }
    delete_account_secrets(&b, 1)?;
    assert_eq!(
        platform.keys(),
        [
            "db/iso-a/account/1/oauth-refresh-token",
            "db/iso-a/account/1/password"
        ]
    );
    delete_account_secrets(&a, 1)?;
    assert!(platform.keys().is_empty());
    Ok(())
}

/// A shared handle (for a refresh that outlives its caller) keeps the
/// database.
#[test]
fn a_shared_handle_keeps_the_database() -> R {
    let platform = Arc::new(MemorySecretStore::new());
    let a = DatabaseSecrets::new(platform.clone(), "share-a".into(), false);
    let shared = a.shared().ok_or(SecretError::Unavailable)?;
    shared.put(&SecretKey::oauth_refresh_token(1), &secret("t"))?;
    assert_eq!(
        platform.keys(),
        ["db/share-a/account/1/oauth-refresh-token"]
    );
    Ok(())
}

/// A secret stored before the change is moved on its first read, and a
/// second database never takes the others.
#[test]
fn the_older_keys_move_to_one_database_only() -> R {
    let platform = Arc::new(MemorySecretStore::new());
    platform.put(&SecretKey::account_password(1), &secret("pw-1"))?;
    platform.put(&SecretKey::account_password(2), &secret("pw-2"))?;

    // Made after the change: never looks.
    let fresh = DatabaseSecrets::new(platform.clone(), "old-c".into(), false);
    assert_eq!(read(&fresh, &SecretKey::account_password(1))?, None);
    assert_eq!(
        platform.keys(),
        ["account/1/password", "account/2/password"]
    );

    let a = DatabaseSecrets::new(platform.clone(), "old-a".into(), true);
    // Nothing found, nothing claimed.
    assert_eq!(read(&a, &SecretKey::oauth_refresh_token(1))?, None);
    assert_eq!(
        platform.keys(),
        ["account/1/password", "account/2/password"]
    );

    assert_eq!(
        read(&a, &SecretKey::account_password(1))?,
        Some(b"pw-1".to_vec())
    );
    assert_eq!(
        platform.keys(),
        [
            "account/2/password",
            "db/old-a/account/1/password",
            "legacy/adopted-by"
        ]
    );
    assert_eq!(
        read(&a, &SecretKey::account_password(1))?,
        Some(b"pw-1".to_vec())
    );

    // From before the change too, but second.
    let b = DatabaseSecrets::new(platform.clone(), "old-b".into(), true);
    assert_eq!(read(&b, &SecretKey::account_password(2))?, None);
    assert_eq!(read(&b, &SecretKey::account_password(1))?, None);
    delete_account_secrets(&b, 2)?;
    assert!(platform.keys().contains(&"account/2/password".to_owned()));

    // The first takes the rest, in this process or a later one.
    let a_again = DatabaseSecrets::new(platform.clone(), "old-a".into(), true);
    assert_eq!(
        read(&a_again, &SecretKey::account_password(2))?,
        Some(b"pw-2".to_vec())
    );
    assert_eq!(
        platform.keys(),
        [
            "db/old-a/account/1/password",
            "db/old-a/account/2/password",
            "legacy/adopted-by"
        ]
    );
    Ok(())
}

/// Removing an account removes its older secrets too, even if never read:
/// the removal claims the older keys unless another database has, and
/// then leaves them.
#[test]
fn removing_an_account_removes_its_older_keys() -> R {
    let platform = Arc::new(MemorySecretStore::new());
    platform.put(&SecretKey::account_password(1), &secret("pw-1"))?;
    platform.put(&SecretKey::account_password(4), &secret("pw-4"))?;
    platform.put(&SecretKey::oauth_refresh_token(4), &secret("t-4"))?;
    let a = DatabaseSecrets::new(platform.clone(), "rm-a".into(), true);
    delete_account_secrets(&a, 4)?;
    assert_eq!(platform.keys(), ["account/1/password", "legacy/adopted-by"]);
    let b = DatabaseSecrets::new(platform.clone(), "rm-b".into(), true);
    delete_account_secrets(&b, 1)?;
    assert_eq!(platform.keys().len(), 2, "not B's");
    assert_eq!(
        read(&a, &SecretKey::account_password(1))?,
        Some(b"pw-1".to_vec())
    );
    assert_eq!(
        platform.keys(),
        ["db/rm-a/account/1/password", "legacy/adopted-by"]
    );
    Ok(())
}

/// A database with secrets of its own never claims the older keys just by
/// reading its own: they may be another database's.
#[test]
fn reading_its_own_secret_claims_nothing() -> R {
    let platform = Arc::new(MemorySecretStore::new());
    platform.put(&SecretKey::account_password(1), &secret("a-old"))?;
    let b = DatabaseSecrets::new(platform.clone(), "own-b".into(), true);
    b.put(&SecretKey::account_password(1), &secret("b-new"))?;
    assert_eq!(
        read(&b, &SecretKey::account_password(1))?,
        Some(b"b-new".to_vec())
    );
    assert_eq!(
        platform.keys(),
        ["account/1/password", "db/own-b/account/1/password"]
    );
    let a = DatabaseSecrets::new(platform.clone(), "own-a".into(), true);
    assert_eq!(
        read(&a, &SecretKey::account_password(1))?,
        Some(b"a-old".to_vec())
    );
    Ok(())
}

/// An older key that can no longer be deleted (app data restored to another
/// device) never keeps an account from being removed.
#[test]
fn an_older_key_that_cant_be_deleted_never_blocks_a_removal() -> R {
    let platform = Arc::new(FailingLegacyDelete {
        inner: MemorySecretStore::new(),
        fail: AtomicBool::new(false),
    });
    platform.put(&SecretKey::account_password(1), &secret("pw"))?;
    let a = DatabaseSecrets::new(platform.clone(), "unread-a".into(), true);
    assert!(
        read(&a, &SecretKey::account_password(1))?.is_some(),
        "claimed"
    );
    a.put(&SecretKey::account_password(2), &secret("new"))?;
    platform.fail.store(true, Ordering::SeqCst);
    delete_account_secrets(&a, 2)?;
    assert!(read(&a, &SecretKey::account_password(2))?.is_none());
    Ok(())
}

/// A store whose deletes of the older keys can be made to fail.
struct FailingLegacyDelete {
    inner: MemorySecretStore,
    fail: AtomicBool,
}

impl FailingLegacyDelete {
    fn fails(&self, key: &SecretKey) -> bool {
        self.fail.load(Ordering::SeqCst) && key.as_str().starts_with("account/")
    }
}

impl SecretStore for FailingLegacyDelete {
    fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
        self.inner.put(key, value)
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        self.inner.get(key)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        if self.fails(key) {
            return Err(SecretError::Invalidated);
        }
        self.inner.delete(key)
    }
    fn shared(&self) -> Option<Arc<dyn SecretStore>> {
        None
    }
}

/// The move puts the new key before it deletes the old one: a failure
/// between leaves the secret readable, and the next read deletes the old.
#[test]
fn a_move_that_fails_halfway_keeps_the_secret() -> R {
    let platform = Arc::new(FailingLegacyDelete {
        inner: MemorySecretStore::new(),
        fail: AtomicBool::new(true),
    });
    platform.put(&SecretKey::account_password(1), &secret("pw"))?;
    // Its own id: the process remembers which keys it has cleaned up.
    let a = DatabaseSecrets::new(platform.clone(), "halfway".into(), true);
    let key = SecretKey::account_password(1);
    assert_eq!(read(&a, &key)?, Some(b"pw".to_vec()));
    assert_eq!(
        platform.inner.keys(),
        [
            "account/1/password",
            "db/halfway/account/1/password",
            "legacy/adopted-by"
        ]
    );
    assert_eq!(read(&a, &key)?, Some(b"pw".to_vec()), "still failing");
    platform.fail.store(false, Ordering::SeqCst);
    assert_eq!(read(&a, &key)?, Some(b"pw".to_vec()));
    assert_eq!(
        platform.inner.keys(),
        ["db/halfway/account/1/password", "legacy/adopted-by"]
    );
    Ok(())
}

/// A store that holds the first put of a new key (`db/...`) until the test
/// lets it go, and reports each delete of one.
struct BlockingMove {
    inner: MemorySecretStore,
    entered: Mutex<Option<mpsc::Sender<()>>>,
    go: Mutex<Option<mpsc::Receiver<()>>>,
    deleted: Mutex<Option<mpsc::Sender<()>>>,
}

impl SecretStore for BlockingMove {
    fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
        if key.as_str().starts_with("db/") {
            let entered = self.entered.lock().ok().and_then(|mut e| e.take());
            if let Some(entered) = entered {
                let go = self.go.lock().ok().and_then(|mut g| g.take());
                let _ = entered.send(());
                if let Some(go) = go {
                    let _ = go.recv();
                }
            }
        }
        self.inner.put(key, value)
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        self.inner.get(key)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        if key.as_str().starts_with("db/") {
            if let Some(deleted) = self.deleted.lock().ok().and_then(|d| d.clone()) {
                let _ = deleted.send(());
            }
        }
        self.inner.delete(key)
    }
    fn shared(&self) -> Option<Arc<dyn SecretStore>> {
        None
    }
}

/// A delete while a first read is moving the same older key never leaves
/// the secret behind under the new key: the delete waits for the move.
#[test]
fn a_delete_during_a_move_removes_the_moved_secret() -> R {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel();
    let (deleted_tx, deleted_rx) = mpsc::channel();
    let platform = Arc::new(BlockingMove {
        inner: MemorySecretStore::new(),
        entered: Mutex::new(Some(entered_tx)),
        go: Mutex::new(Some(go_rx)),
        deleted: Mutex::new(Some(deleted_tx)),
    });
    let key = SecretKey::oauth_refresh_token(1);
    platform.put(&key, &secret("t-1"))?;
    let a = Arc::new(DatabaseSecrets::new(
        platform.clone(),
        "race-a".into(),
        true,
    ));

    let reader = {
        let (a, key) = (a.clone(), key.clone());
        thread::spawn(move || read(a.as_ref(), &key))
    };
    // The read holds the moved secret, not yet under the new key.
    entered_rx.recv().map_err(|_| SecretError::Unavailable)?;
    let deleter = {
        let (a, key) = (a.clone(), key.clone());
        thread::spawn(move || a.delete(&key))
    };
    // Without the fix the delete reaches the new key at once; with it, it
    // waits for the move, so this only bounds the wait.
    let _ = deleted_rx.recv_timeout(Duration::from_millis(300));
    go_tx.send(()).map_err(|_| SecretError::Unavailable)?;
    assert_eq!(
        reader.join().map_err(|_| SecretError::Unavailable)??,
        Some(b"t-1".to_vec())
    );
    deleter.join().map_err(|_| SecretError::Unavailable)??;
    assert_eq!(platform.inner.keys(), ["legacy/adopted-by"]);
    Ok(())
}

/// A store whose reads of the marker or of the older keys fail with `error`.
struct FailingLegacyRead {
    inner: MemorySecretStore,
    error: SecretError,
}

impl SecretStore for FailingLegacyRead {
    fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
        self.inner.put(key, value)
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        if key.as_str().starts_with("db/") {
            self.inner.get(key)
        } else {
            Err(self.error.clone())
        }
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.inner.delete(key)
    }
    fn shared(&self) -> Option<Arc<dyn SecretStore>> {
        None
    }
}

/// The older keys are only a fallback: once the marker or an older key
/// can't be read (the keystore key was regenerated), a read this database
/// has no secret for is `None`, not an error. Secure storage that is only
/// unavailable for now stays an error.
#[test]
fn an_unreadable_older_key_is_no_secret() -> R {
    for (n, error) in [
        SecretError::Invalidated,
        SecretError::Other {
            reason: "test".to_owned(),
        },
    ]
    .into_iter()
    .enumerate()
    {
        let platform = Arc::new(FailingLegacyRead {
            inner: MemorySecretStore::new(),
            error,
        });
        let a = DatabaseSecrets::new(platform.clone(), format!("unreadable-{n}"), true);
        a.put(&SecretKey::account_password(1), &secret("pw"))?;
        assert_eq!(read(&a, &SecretKey::oauth_refresh_token(1))?, None);
        assert_eq!(
            read(&a, &SecretKey::account_password(1))?,
            Some(b"pw".to_vec())
        );
    }
    let platform = Arc::new(FailingLegacyRead {
        inner: MemorySecretStore::new(),
        error: SecretError::Unavailable,
    });
    let a = DatabaseSecrets::new(platform.clone(), "unreadable-later".into(), true);
    assert_eq!(
        read(&a, &SecretKey::oauth_refresh_token(1)),
        Err(SecretError::Unavailable)
    );
    Ok(())
}

/// Removing an account this database never had an older key for claims
/// nothing: a database whose accounts were all added after the upgrade
/// never takes another database's older keys.
#[test]
fn removing_an_account_without_an_older_key_claims_nothing() -> R {
    let platform = Arc::new(MemorySecretStore::new());
    platform.put(&SecretKey::account_password(1), &secret("b-old"))?;
    let a = DatabaseSecrets::new(platform.clone(), "noclaim-a".into(), true);
    a.put(&SecretKey::account_password(5), &secret("a-new"))?;
    delete_account_secrets(&a, 5)?;
    assert_eq!(platform.keys(), ["account/1/password"]);
    let b = DatabaseSecrets::new(platform.clone(), "noclaim-b".into(), true);
    assert_eq!(
        read(&b, &SecretKey::account_password(1))?,
        Some(b"b-old".to_vec())
    );
    Ok(())
}
