//! S/MIME certificates in the store and `.p12` import through `SmimeKeyStore` (#665, ADR 0015).
//! The fixtures are `tests/fixtures/smime/`; fingerprints come from their OpenSSL `.expected`
//! files, never from the code under test.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use mailcrane_core::smime::{self, *};
use mailcrane_smime::test_ops::TestKeyOps;
use mailcrane_smime::KeyAlgorithm;
use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

const PASSWORD: &str = "fixture-password";
const NOW: i64 = 1_800_000_000;

fn fixture(name: &str) -> Result<Vec<u8>, std::io::Error> {
    std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/smime")
            .join(name),
    )
}

/// The SHA-256 fingerprint OpenSSL printed for a certificate fixture, upper-case hex.
fn oracle_fingerprint(name: &str) -> Result<String, Box<dyn std::error::Error>> {
    let text = String::from_utf8(fixture(&format!("{name}.expected"))?)?;
    let line = text
        .lines()
        .find_map(|l| l.strip_prefix("sha256 Fingerprint="))
        .ok_or("no fingerprint line")?;
    Ok(line.replace(':', ""))
}

fn account(email: &str) -> NewAccount {
    NewAccount {
        display_name: "Ann".into(),
        email: email.into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: email.into(),
    }
}

fn open(dir: &Path) -> Result<Store, StoreError> {
    Store::open(dir.join("m.db"))
}

#[test]
fn a_p12_import_puts_the_key_in_the_keystore_and_the_certificate_in_the_store() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let keys = TestKeyOps::new();
    let leaf = smime::import_pkcs12(
        &store,
        &keys,
        a,
        &fixture("alice-pbes2-aes.p12")?,
        PASSWORD,
        NOW,
    )?;
    let fpr = oracle_fingerprint("alice")?;
    assert_eq!(leaf.fingerprint, fpr);
    assert!(keys.has_key(&key_alias(a, &fpr)));
    assert_eq!(keys.aliases()?, [key_alias(a, &fpr)]);
    let rows = smime::certificates(&store, a)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source, SmimeCertSource::Own);
    assert_eq!(rows[0].fingerprint, fpr);
    assert_eq!(rows[0].der, fixture("alice.der")?);
    assert!(rows[0].can_sign && rows[0].can_encrypt);
    // Both SAN addresses, lower-cased, find it whatever their case.
    assert_eq!(
        rows[0].addresses,
        ["alice.second@example.org", "alice@example.org"]
    );
    let found = smime::certificates_for_address(&store, a, "Alice.Second@EXAMPLE.org", NOW)?;
    assert_eq!(found.len(), 1);
    // Only the leaf is stored: the CA went to the keystore with the key, not to the table.
    assert!(smime::certificates_for_address(&store, a, "ca@example.org", NOW)?.is_empty());
    Ok(())
}

#[test]
fn every_supported_cipher_and_key_type_imports() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    for (file, password, cert) in [
        ("alice-legacy-rc2-40.p12", PASSWORD, "alice"),
        ("alice-3des.p12", PASSWORD, "alice"),
        ("alice-empty-password.p12", "", "alice"),
        ("alice-emoji-password.p12", "pässwörd-🔒", "alice"),
        ("carol-p256.p12", PASSWORD, "carol"),
    ] {
        let keys = TestKeyOps::new();
        let leaf = smime::import_pkcs12(&store, &keys, a, &fixture(file)?, password, NOW)
            .map_err(|e| format!("{file}: {e}"))?;
        assert_eq!(leaf.fingerprint, oracle_fingerprint(cert)?, "{file}");
        assert!(keys.has_key(&key_alias(a, &leaf.fingerprint)), "{file}");
    }
    // Alice imported five times is still one row; Carol is the other.
    assert_eq!(smime::certificates(&store, a)?.len(), 2);
    let carol = smime::certificates_for_address(&store, a, "carol@example.org", NOW)?;
    assert_eq!(carol.len(), 1);
    assert!(carol[0].can_sign && !carol[0].can_encrypt);
    Ok(())
}

#[test]
fn a_refused_p12_changes_nothing() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let keys = TestKeyOps::new();
    for (file, password, want) in [
        ("alice-pbes2-aes.p12", "wrong", Pkcs12Error::WrongPassword),
        ("alice-rc4.p12", PASSWORD, Pkcs12Error::LegacyCipher),
        ("certs-only.p12", PASSWORD, Pkcs12Error::NoKey),
        ("pem-renamed.p12", PASSWORD, Pkcs12Error::Malformed),
        ("frank-ed25519.p12", PASSWORD, Pkcs12Error::UnsupportedKey),
    ] {
        let got = smime::import_pkcs12(&store, &keys, a, &fixture(file)?, password, NOW);
        assert!(
            matches!(got, Err(SmimeError::Pkcs12(e)) if e == want),
            "{file}: {got:?}"
        );
    }
    assert!(keys.aliases()?.is_empty());
    assert!(smime::certificates(&store, a)?.is_empty());
    Ok(())
}

#[test]
fn an_import_for_no_account_touches_nothing() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let keys = TestKeyOps::new();
    let got = smime::import_pkcs12(
        &store,
        &keys,
        AccountId(42),
        &fixture("alice-pbes2-aes.p12")?,
        PASSWORD,
        NOW,
    );
    assert!(matches!(got, Err(SmimeError::NoAccount)), "{got:?}");
    assert!(keys.aliases()?.is_empty());
    Ok(())
}

/// What [`FlakyKeyStore`] does with an import.
#[derive(Clone, Copy)]
enum Import {
    /// Refuses it, writing nothing.
    Refuse,
    /// Writes the key, then fails (as a platform keystore can while storing the chain).
    WriteThenFail,
}

/// A keystore that fails imports as told, and deletions of the aliases containing `refuse_delete`
/// (every alias for "").
struct FlakyKeyStore {
    inner: TestKeyOps,
    import: Import,
    refuse_delete: Option<String>,
}

impl FlakyKeyStore {
    fn new(inner: TestKeyOps, import: Import, refuse_delete: Option<&str>) -> Self {
        Self {
            inner,
            import,
            refuse_delete: refuse_delete.map(str::to_owned),
        }
    }
}

impl SmimeKeyOps for FlakyKeyStore {
    fn sign(
        &self,
        alias: &str,
        algorithm: mailcrane_smime::SignatureAlgorithm,
        digest: &[u8],
    ) -> Result<Vec<u8>, KeyOpsError> {
        self.inner.sign(alias, algorithm, digest)
    }
    fn decrypt_key_transport(
        &self,
        alias: &str,
        padding: mailcrane_smime::KeyTransport,
        wrapped: &[u8],
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, KeyOpsError> {
        self.inner.decrypt_key_transport(alias, padding, wrapped)
    }
    fn has_key(&self, alias: &str) -> bool {
        self.inner.has_key(alias)
    }
}

impl SmimeKeyStore for FlakyKeyStore {
    fn import_private_key(
        &self,
        alias: &str,
        algorithm: KeyAlgorithm,
        pkcs8: &[u8],
        chain: &[Vec<u8>],
    ) -> Result<(), KeyOpsError> {
        if let Import::WriteThenFail = self.import {
            self.inner
                .import_private_key(alias, algorithm, pkcs8, chain)?;
        }
        Err(KeyOpsError::Failed {
            reason: "test refuses",
        })
    }
    fn delete_key(&self, alias: &str) -> Result<(), KeyOpsError> {
        if let Some(refused) = &self.refuse_delete {
            if alias.contains(refused.as_str()) {
                return Err(KeyOpsError::Failed {
                    reason: "test refuses",
                });
            }
        }
        self.inner.delete_key(alias)
    }
    fn aliases(&self) -> Result<Vec<String>, KeyOpsError> {
        self.inner.aliases()
    }
}

#[test]
fn a_keystore_refusal_stores_no_certificate() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let keys = FlakyKeyStore::new(TestKeyOps::new(), Import::Refuse, None);
    let got = smime::import_pkcs12(
        &store,
        &keys,
        a,
        &fixture("alice-pbes2-aes.p12")?,
        PASSWORD,
        NOW,
    );
    assert!(matches!(got, Err(SmimeError::KeyStore(_))), "{got:?}");
    assert!(smime::certificates(&store, a)?.is_empty());
    Ok(())
}

#[test]
fn a_keystore_import_that_fails_after_writing_leaves_no_key() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let keys = FlakyKeyStore::new(TestKeyOps::new(), Import::WriteThenFail, None);
    let got = smime::import_pkcs12(
        &store,
        &keys,
        a,
        &fixture("alice-pbes2-aes.p12")?,
        PASSWORD,
        NOW,
    );
    assert!(matches!(got, Err(SmimeError::KeyStore(_))), "{got:?}");
    assert!(keys.aliases()?.is_empty(), "the half-written key was left");
    assert!(smime::certificates(&store, a)?.is_empty());
    Ok(())
}

#[test]
fn a_reimport_keeps_the_key_the_keystore_holds() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let keys = TestKeyOps::new();
    let p12 = fixture("alice-pbes2-aes.p12")?;
    smime::import_pkcs12(&store, &keys, a, &p12, PASSWORD, NOW)?;
    let fpr = oracle_fingerprint("alice")?;
    assert!(store.delete_smime_cert(a, &fpr)?);
    // A keystore that refuses imports: the re-import must not try one, only restore the row.
    let keys = FlakyKeyStore::new(keys, Import::Refuse, None);
    smime::import_pkcs12(&store, &keys, a, &p12, PASSWORD, NOW + 1)?;
    assert_eq!(keys.aliases()?, [key_alias(a, &fpr)]);
    let row = store.smime_cert(a, &fpr)?.ok_or("row not restored")?;
    assert_eq!(row.source, SmimeCertSource::Own);
    Ok(())
}

#[test]
fn a_failed_key_deletion_leaves_no_own_row_and_a_retry_clears_the_key() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let keys = TestKeyOps::new();
    smime::import_pkcs12(
        &store,
        &keys,
        a,
        &fixture("alice-pbes2-aes.p12")?,
        PASSWORD,
        NOW,
    )?;
    let fpr = oracle_fingerprint("alice")?;
    let failing = FlakyKeyStore::new(keys, Import::Refuse, Some(""));
    let got = smime::delete_certificate(&store, &failing, a, &fpr);
    assert!(matches!(got, Err(SmimeError::KeyStore(_))), "{got:?}");
    // The own row is gone (never an own row without its key); the key is left over.
    assert!(store.smime_cert(a, &fpr)?.is_none());
    let keys = failing.inner;
    assert!(keys.has_key(&key_alias(a, &fpr)));
    // Trying again clears it.
    assert!(!smime::delete_certificate(&store, &keys, a, &fpr)?);
    assert!(keys.aliases()?.is_empty());
    Ok(())
}

/// A keystore whose `has_key` is always false, as a platform's is for an invalidated key or a
/// lookup that failed; everything else goes to `inner`.
struct BlindKeyStore(TestKeyOps);

impl SmimeKeyOps for BlindKeyStore {
    fn sign(
        &self,
        alias: &str,
        algorithm: mailcrane_smime::SignatureAlgorithm,
        digest: &[u8],
    ) -> Result<Vec<u8>, KeyOpsError> {
        self.0.sign(alias, algorithm, digest)
    }
    fn decrypt_key_transport(
        &self,
        alias: &str,
        padding: mailcrane_smime::KeyTransport,
        wrapped: &[u8],
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, KeyOpsError> {
        self.0.decrypt_key_transport(alias, padding, wrapped)
    }
    fn has_key(&self, _alias: &str) -> bool {
        false
    }
}

impl SmimeKeyStore for BlindKeyStore {
    fn key_present(&self, _alias: &str) -> Result<bool, KeyOpsError> {
        Err(KeyOpsError::Failed {
            reason: "test lookup fails",
        })
    }
    fn import_private_key(
        &self,
        alias: &str,
        algorithm: KeyAlgorithm,
        pkcs8: &[u8],
        chain: &[Vec<u8>],
    ) -> Result<(), KeyOpsError> {
        self.0.import_private_key(alias, algorithm, pkcs8, chain)
    }
    fn delete_key(&self, alias: &str) -> Result<(), KeyOpsError> {
        self.0.delete_key(alias)
    }
    fn aliases(&self) -> Result<Vec<String>, KeyOpsError> {
        self.0.aliases()
    }
}

/// #666 review: an import whose keystore lookup fails stops, and never writes over the key that
/// may be there.
#[test]
fn an_import_stops_when_the_keystore_lookup_fails() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let blind = BlindKeyStore(TestKeyOps::new());
    let got = smime::import_pkcs12(
        &store,
        &blind,
        a,
        &fixture("alice-pbes2-aes.p12")?,
        PASSWORD,
        NOW,
    );
    assert!(matches!(got, Err(SmimeError::KeyStore(_))), "{got:?}");
    assert!(blind.0.aliases()?.is_empty());
    assert!(smime::certificates(&store, a)?.is_empty());
    Ok(())
}

/// #666 review: a peer certificate's removal succeeds even when deleting a leftover key fails;
/// the sweep deletes that key later.
#[test]
fn a_peer_removal_succeeds_when_the_key_deletion_fails() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let fpr = oracle_fingerprint("alice")?;
    smime::add_peer_certificate(&store, a, &fixture("alice.der")?, None, NOW)?;
    let failing = FlakyKeyStore::new(TestKeyOps::new(), Import::Refuse, Some(""));
    assert!(smime::delete_certificate(&store, &failing, a, &fpr)?);
    assert!(store.smime_cert(a, &fpr)?.is_none());
    Ok(())
}

/// #666 review: removing a certificate deletes its key even when `has_key` can't see it.
#[test]
fn deleting_a_certificate_deletes_a_key_has_key_cant_see() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let keys = TestKeyOps::new();
    smime::import_pkcs12(
        &store,
        &keys,
        a,
        &fixture("alice-pbes2-aes.p12")?,
        PASSWORD,
        NOW,
    )?;
    let fpr = oracle_fingerprint("alice")?;
    let blind = BlindKeyStore(keys);
    assert!(smime::delete_certificate(&store, &blind, a, &fpr)?);
    assert!(blind.0.aliases()?.is_empty());
    Ok(())
}

#[test]
fn deleting_a_peer_row_also_deletes_a_key_left_under_its_alias() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let keys = TestKeyOps::new();
    let alice = fixture("alice.der")?;
    smime::import_pkcs12(
        &store,
        &keys,
        a,
        &fixture("alice-pbes2-aes.p12")?,
        PASSWORD,
        NOW,
    )?;
    let fpr = oracle_fingerprint("alice")?;
    // The own row's deletion leaves the key behind, then a correspondent's mail brings the same
    // certificate back as a peer's.
    let failing = FlakyKeyStore::new(keys, Import::Refuse, Some(""));
    assert!(smime::delete_certificate(&store, &failing, a, &fpr).is_err());
    let keys = failing.inner;
    smime::add_peer_certificate(&store, a, &alice, None, NOW + 1)?;
    assert_eq!(
        store.smime_cert(a, &fpr)?.ok_or("missing")?.source,
        SmimeCertSource::Peer
    );
    // Deleting the peer row takes the key with it.
    assert!(smime::delete_certificate(&store, &keys, a, &fpr)?);
    assert!(keys.aliases()?.is_empty());
    Ok(())
}

#[test]
fn an_account_key_that_fails_to_delete_doesnt_stop_the_others() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let keys = TestKeyOps::new();
    for p12 in ["alice-pbes2-aes.p12", "carol-p256.p12"] {
        smime::import_pkcs12(&store, &keys, a, &fixture(p12)?, PASSWORD, NOW)?;
    }
    let alice = oracle_fingerprint("alice")?;
    let carol = oracle_fingerprint("carol")?;
    // Aliases come back sorted, so Alice's (3B…) is tried before Carol's (41…): her failure must
    // not stop Carol's deletion.
    let failing = FlakyKeyStore::new(keys, Import::Refuse, Some(&alice));
    let got = smime::delete_account_keys(&failing, a);
    assert!(matches!(got, Err(SmimeError::KeyStore(_))), "{got:?}");
    assert!(!failing.has_key(&key_alias(a, &carol)));
    assert_eq!(failing.aliases()?, [key_alias(a, &alice)]);
    // Once the keystore lets it go, a retry deletes the rest.
    let keys = failing.inner;
    assert_eq!(smime::delete_account_keys(&keys, a)?, 1);
    assert!(keys.aliases()?.is_empty());
    Ok(())
}

/// A keystore that, after writing the key, starts `delete_certificate` for the same certificate on
/// another thread and gives it time to run before the import goes on to store the row.
struct RacingKeyStore {
    inner: Arc<TestKeyOps>,
    db: PathBuf,
    account: AccountId,
    deleter: Mutex<Option<std::thread::JoinHandle<Result<bool, String>>>>,
    finished_during_import: AtomicBool,
}

impl SmimeKeyOps for RacingKeyStore {
    fn sign(
        &self,
        alias: &str,
        algorithm: mailcrane_smime::SignatureAlgorithm,
        digest: &[u8],
    ) -> Result<Vec<u8>, KeyOpsError> {
        self.inner.sign(alias, algorithm, digest)
    }
    fn decrypt_key_transport(
        &self,
        alias: &str,
        padding: mailcrane_smime::KeyTransport,
        wrapped: &[u8],
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, KeyOpsError> {
        self.inner.decrypt_key_transport(alias, padding, wrapped)
    }
    fn has_key(&self, alias: &str) -> bool {
        self.inner.has_key(alias)
    }
}

impl SmimeKeyStore for RacingKeyStore {
    fn import_private_key(
        &self,
        alias: &str,
        algorithm: KeyAlgorithm,
        pkcs8: &[u8],
        chain: &[Vec<u8>],
    ) -> Result<(), KeyOpsError> {
        self.inner
            .import_private_key(alias, algorithm, pkcs8, chain)?;
        let fingerprint = alias
            .strip_prefix(&key_alias_prefix(self.account))
            .unwrap_or_default()
            .to_owned();
        let (inner, db, account) = (Arc::clone(&self.inner), self.db.clone(), self.account);
        let deleter = std::thread::spawn(move || {
            let store = Store::open(db).map_err(|e| e.to_string())?;
            smime::delete_certificate(&store, &*inner, account, &fingerprint)
                .map_err(|e| e.to_string())
        });
        let waited = std::time::Instant::now();
        while !deleter.is_finished() && waited.elapsed() < std::time::Duration::from_millis(500) {
            std::thread::yield_now();
        }
        self.finished_during_import
            .store(deleter.is_finished(), Ordering::SeqCst);
        if let Ok(mut slot) = self.deleter.lock() {
            *slot = Some(deleter);
        }
        Ok(())
    }
    fn delete_key(&self, alias: &str) -> Result<(), KeyOpsError> {
        self.inner.delete_key(alias)
    }
    fn aliases(&self) -> Result<Vec<String>, KeyOpsError> {
        self.inner.aliases()
    }
}

#[test]
fn a_delete_during_an_import_waits_and_never_leaves_an_own_row_without_its_key() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let keys = RacingKeyStore {
        inner: Arc::new(TestKeyOps::new()),
        db: dir.path().join("m.db"),
        account: a,
        deleter: Mutex::new(None),
        finished_during_import: AtomicBool::new(false),
    };
    smime::import_pkcs12(
        &store,
        &keys,
        a,
        &fixture("alice-pbes2-aes.p12")?,
        PASSWORD,
        NOW,
    )?;
    assert!(
        !keys.finished_during_import.load(Ordering::SeqCst),
        "the delete ran between the keystore write and the row"
    );
    let deleter = keys
        .deleter
        .lock()
        .map_err(|_| "poisoned")?
        .take()
        .ok_or("no delete started")?;
    let deleted = deleter.join().map_err(|_| "delete thread panicked")??;
    // The delete ran after the import, so it found the row and took both.
    assert!(deleted);
    let fpr = oracle_fingerprint("alice")?;
    assert!(store.smime_cert(a, &fpr)?.is_none());
    assert!(keys.inner.aliases()?.is_empty());
    Ok(())
}

/// A keystore that, while importing, removes the account through a second connection, so the
/// certificate can't be stored afterwards.
struct AccountRemovingKeyStore {
    inner: TestKeyOps,
    db: PathBuf,
    account: AccountId,
}

impl SmimeKeyOps for AccountRemovingKeyStore {
    fn sign(
        &self,
        alias: &str,
        algorithm: mailcrane_smime::SignatureAlgorithm,
        digest: &[u8],
    ) -> Result<Vec<u8>, KeyOpsError> {
        self.inner.sign(alias, algorithm, digest)
    }
    fn decrypt_key_transport(
        &self,
        alias: &str,
        padding: mailcrane_smime::KeyTransport,
        wrapped: &[u8],
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, KeyOpsError> {
        self.inner.decrypt_key_transport(alias, padding, wrapped)
    }
    fn has_key(&self, alias: &str) -> bool {
        self.inner.has_key(alias)
    }
}

impl SmimeKeyStore for AccountRemovingKeyStore {
    fn import_private_key(
        &self,
        alias: &str,
        algorithm: KeyAlgorithm,
        pkcs8: &[u8],
        chain: &[Vec<u8>],
    ) -> Result<(), KeyOpsError> {
        self.inner
            .import_private_key(alias, algorithm, pkcs8, chain)?;
        let gone = Store::open(&self.db)
            .and_then(|s| s.delete_account(self.account))
            .map_err(|_| KeyOpsError::Failed {
                reason: "test store",
            })?;
        if gone {
            Ok(())
        } else {
            Err(KeyOpsError::Failed {
                reason: "test account",
            })
        }
    }
    fn delete_key(&self, alias: &str) -> Result<(), KeyOpsError> {
        self.inner.delete_key(alias)
    }
    fn aliases(&self) -> Result<Vec<String>, KeyOpsError> {
        self.inner.aliases()
    }
}

#[test]
fn a_store_failure_after_the_keystore_import_deletes_the_new_key() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let keys = AccountRemovingKeyStore {
        inner: TestKeyOps::new(),
        db: dir.path().join("m.db"),
        account: a,
    };
    let got = smime::import_pkcs12(
        &store,
        &keys,
        a,
        &fixture("alice-pbes2-aes.p12")?,
        PASSWORD,
        NOW,
    );
    assert!(matches!(got, Err(SmimeError::Store(_))), "{got:?}");
    assert!(
        keys.aliases()?.is_empty(),
        "the key imported was left behind"
    );
    Ok(())
}

#[test]
fn own_certificates_need_their_key_and_a_usable_strong_key() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let keys = TestKeyOps::new();
    let alice = fixture("alice.der")?;
    let got = smime::add_own_certificate(&store, &keys, a, &alice, NOW);
    assert!(
        matches!(got, Err(SmimeError::KeyStore(KeyOpsError::AliasMissing))),
        "{got:?}"
    );
    let weak = smime::add_own_certificate(&store, &keys, a, &fixture("erin-weak.der")?, NOW);
    assert!(matches!(weak, Err(SmimeError::WeakKey)), "{weak:?}");
    let server =
        smime::add_own_certificate(&store, &keys, a, &fixture("judy-server-auth.der")?, NOW);
    assert!(matches!(server, Err(SmimeError::Unusable)), "{server:?}");
    assert!(smime::certificates(&store, a)?.is_empty());
    // With the key in the keystore (imported, then its row lost), the certificate is re-added.
    smime::import_pkcs12(
        &store,
        &keys,
        a,
        &fixture("alice-pbes2-aes.p12")?,
        PASSWORD,
        NOW,
    )?;
    let fpr = oracle_fingerprint("alice")?;
    assert!(store.delete_smime_cert(a, &fpr)?);
    let info = smime::add_own_certificate(&store, &keys, a, &alice, NOW)?;
    assert_eq!(info.fingerprint, fpr);
    assert_eq!(
        smime::certificates(&store, a)?[0].source,
        SmimeCertSource::Own
    );
    Ok(())
}

#[test]
fn peer_certificates_keep_valid_capabilities_and_never_demote_our_own() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let keys = TestKeyOps::new();
    // SMIMECapabilities: SEQUENCE { SEQUENCE { aes256-CBC } } (RFC 8551 §2.5.2).
    let caps = [
        0x30, 0x0D, 0x30, 0x0B, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2A,
    ];
    let carol = smime::add_peer_certificate(&store, a, &fixture("carol.der")?, Some(&caps), NOW)?;
    assert_eq!(carol.fingerprint, oracle_fingerprint("carol")?);
    let row = store.smime_cert(a, &carol.fingerprint)?.ok_or("missing")?;
    assert_eq!(row.source, SmimeCertSource::Peer);
    assert_eq!(row.capabilities.as_deref(), Some(&caps[..]));
    // Garbage capabilities are dropped, and the stored ones stay.
    smime::add_peer_certificate(&store, a, &fixture("carol.der")?, Some(&[0xFF, 0x01]), NOW)?;
    let row = store.smime_cert(a, &carol.fingerprint)?.ok_or("missing")?;
    assert_eq!(row.capabilities.as_deref(), Some(&caps[..]));
    // A correspondent's copy of our own certificate leaves it ours.
    smime::import_pkcs12(
        &store,
        &keys,
        a,
        &fixture("alice-pbes2-aes.p12")?,
        PASSWORD,
        NOW,
    )?;
    smime::add_peer_certificate(&store, a, &fixture("alice.der")?, None, NOW + 1)?;
    let fpr = oracle_fingerprint("alice")?;
    let own = store.smime_cert(a, &fpr)?.ok_or("missing")?;
    assert_eq!(own.source, SmimeCertSource::Own);
    // Bad bytes and unknown accounts are typed errors.
    assert!(matches!(
        smime::add_peer_certificate(&store, a, b"not a certificate", None, NOW),
        Err(SmimeError::Cert(_))
    ));
    assert!(matches!(
        smime::add_peer_certificate(&store, AccountId(42), &fixture("carol.der")?, None, NOW),
        Err(SmimeError::NoAccount)
    ));
    Ok(())
}

#[test]
fn deleting_certificates_and_accounts_deletes_their_keys() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let keys = TestKeyOps::new();
    // Twelve accounts, so account 1's alias prefix must not match account 12's.
    let mut ids = Vec::new();
    for i in 0..12 {
        ids.push(store.insert_account(&account(&format!("u{i}@example.org")))?);
    }
    let first = ids[0];
    let twelfth = ids[11];
    assert!(twelfth.0.to_string().starts_with(&first.0.to_string()));
    for id in [first, twelfth] {
        smime::import_pkcs12(
            &store,
            &keys,
            id,
            &fixture("alice-pbes2-aes.p12")?,
            PASSWORD,
            NOW,
        )?;
    }
    smime::add_peer_certificate(&store, first, &fixture("carol.der")?, None, NOW)?;
    let alice = oracle_fingerprint("alice")?;
    let carol = oracle_fingerprint("carol")?;
    // A peer's certificate has no key to delete.
    assert!(smime::delete_certificate(&store, &keys, first, &carol)?);
    assert_eq!(keys.aliases()?.len(), 2);
    assert!(!smime::delete_certificate(&store, &keys, first, &carol)?);
    // Our own takes its key with it.
    assert!(smime::delete_certificate(&store, &keys, first, &alice)?);
    assert!(!keys.has_key(&key_alias(first, &alice)));
    assert!(keys.has_key(&key_alias(twelfth, &alice)));
    // Removing an account: rows by cascade, keys by prefix, nobody else's.
    smime::import_pkcs12(
        &store,
        &keys,
        first,
        &fixture("carol-p256.p12")?,
        PASSWORD,
        NOW,
    )?;
    assert!(store.delete_account(first)?);
    assert!(smime::certificates(&store, first)?.is_empty());
    assert_eq!(smime::delete_account_keys(&keys, first)?, 1);
    assert_eq!(keys.aliases()?, [key_alias(twelfth, &alice)]);
    Ok(())
}

#[test]
fn the_sweep_deletes_only_keys_with_no_own_row() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let keys = TestKeyOps::new();
    let a = store.insert_account(&account("alice@example.org"))?;
    let b = store.insert_account(&account("bob@example.org"))?;
    let alice = oracle_fingerprint("alice")?;
    let carol = oracle_fingerprint("carol")?;
    // a's own alice: kept.
    smime::import_pkcs12(
        &store,
        &keys,
        a,
        &fixture("alice-pbes2-aes.p12")?,
        PASSWORD,
        NOW,
    )?;
    // b holds carol only as a peer, yet a key sits at its alias (a row that lost its key's
    // ownership): deleted.
    smime::add_peer_certificate(&store, b, &fixture("carol.der")?, None, NOW)?;
    let p256 = mailcrane_smime::pkcs12::parse(&fixture("carol-p256.p12")?, PASSWORD)?;
    keys.import_private_key(
        &key_alias(b, &carol),
        p256.key.algorithm(),
        p256.key.pkcs8_der(),
        &[],
    )?;
    // A removed account's key: deleted.
    keys.import_private_key(
        &key_alias(AccountId(999), &alice),
        p256.key.algorithm(),
        p256.key.pkcs8_der(),
        &[],
    )?;
    // Names the sweep doesn't own, even under its prefix: kept.
    let foreign = [
        "mailcrane_secrets_v1".to_owned(),
        format!("mailcrane-smime-999-{}", alice.to_ascii_lowercase()),
        format!("mailcrane-smime-0999-{alice}"),
    ];
    for alias in &foreign {
        keys.import_private_key(alias, p256.key.algorithm(), p256.key.pkcs8_der(), &[])?;
    }
    assert_eq!(smime::sweep_orphan_keys(&store, &keys)?, 2);
    let mut left = keys.aliases()?;
    left.sort();
    let mut want = vec![key_alias(a, &alice)];
    want.extend(foreign.iter().cloned());
    want.sort();
    assert_eq!(left, want);
    // Nothing more to do the second time.
    assert_eq!(smime::sweep_orphan_keys(&store, &keys)?, 0);
    Ok(())
}

#[test]
fn a_refused_deletion_doesnt_stop_the_sweep() -> R {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path())?;
    let inner = TestKeyOps::new();
    let alice = oracle_fingerprint("alice")?;
    let p256 = mailcrane_smime::pkcs12::parse(&fixture("carol-p256.p12")?, PASSWORD)?;
    for id in [7, 8, 9] {
        inner.import_private_key(
            &key_alias(AccountId(id), &alice),
            p256.key.algorithm(),
            p256.key.pkcs8_der(),
            &[],
        )?;
    }
    let keys = FlakyKeyStore::new(inner, Import::Refuse, Some("-8-"));
    let got = smime::sweep_orphan_keys(&store, &keys);
    assert!(
        matches!(got, Err(SmimeError::KeyStore(KeyOpsError::Failed { .. }))),
        "{got:?}"
    );
    assert_eq!(keys.inner.aliases()?, [key_alias(AccountId(8), &alice)]);
    Ok(())
}
