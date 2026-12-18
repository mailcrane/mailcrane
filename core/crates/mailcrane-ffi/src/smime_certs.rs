//! The S/MIME certificate calls the settings UI needs (#666, used by #669): import a `.p12`, list,
//! remove, and sweep keystore keys whose certificate is gone. Thin wrappers over
//! `mailcrane_core::smime`, with the keys the app installed ([`crate::smime_keys::installed`]).
//!
//! Records carry plain fields and codes, never a certificate's DER or any key material. Every
//! call is a sync export: the app calls it on `Dispatchers.IO`, never the main thread, as the
//! keystore may block. Nothing here is reachable while the crypto flag is off (#669).

use std::sync::Arc;

use mailcrane_core::smime::{
    self, KeyOpsError, Pkcs12Error, SmimeCertRow, SmimeCertSource, SmimeError,
};
use mailcrane_smime::SmimeKeyStore;
use mailcrane_store::{AccountId, Store};
use zeroize::Zeroizing;

use crate::smime_keys::{installed, ForeignSmimeKeys};

/// Why an S/MIME certificate call failed. A code only: the app shows its own sentence for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum SmimeFailure {
    /// The password doesn't open the file (or isn't UTF-8).
    #[error("wrong password")]
    WrongPassword,
    /// Not a PKCS #12 file, or a broken one.
    #[error("malformed")]
    Malformed,
    /// Encrypted with an obsolete cipher: re-export it with a modern one.
    #[error("legacy cipher")]
    LegacyCipher,
    /// Over a size, count or iteration limit.
    #[error("over limit")]
    OverLimit,
    /// No private key in the file.
    #[error("no key")]
    NoKey,
    /// The private key has no certificate in the file.
    #[error("no matching certificate")]
    NoMatchingCertificate,
    /// The key isn't RSA, ECDSA P-256 or ECDSA P-384.
    #[error("unsupported key")]
    UnsupportedKey,
    /// The certificate is malformed or too large.
    #[error("bad certificate")]
    BadCertificate,
    /// The certificate can neither sign nor encrypt S/MIME.
    #[error("unusable")]
    Unusable,
    /// The key is too weak (RSA under 2048 bits).
    #[error("weak key")]
    WeakKey,
    /// A debug build takes only certificates on example domains (ADR 0010).
    #[error("not a test key")]
    NotATestKey,
    /// No account has this id.
    #[error("no account")]
    NoAccount,
    /// The keystore key was invalidated.
    #[error("key invalidated")]
    KeyInvalidated,
    /// The keystore needs the user's screen lock first.
    #[error("authentication required")]
    AuthenticationRequired,
    /// The keystore can't store this kind of key.
    #[error("key unsupported")]
    KeyUnsupported,
    /// The keystore failed (or the app hasn't installed its S/MIME keys yet).
    #[error("keystore")]
    KeyStore,
    /// The database failed.
    #[error("storage")]
    Storage,
}

impl From<&SmimeError> for SmimeFailure {
    fn from(e: &SmimeError) -> Self {
        // No `_` arm: a new core variant must be mapped here.
        match e {
            SmimeError::Cert(_) => Self::BadCertificate,
            SmimeError::Pkcs12(p) => (*p).into(),
            SmimeError::KeyStore(k) => (*k).into(),
            SmimeError::Store(_) => Self::Storage,
            SmimeError::NoAccount => Self::NoAccount,
            SmimeError::Unusable => Self::Unusable,
            SmimeError::WeakKey => Self::WeakKey,
        }
    }
}

impl From<Pkcs12Error> for SmimeFailure {
    fn from(e: Pkcs12Error) -> Self {
        match e {
            Pkcs12Error::WrongPassword => Self::WrongPassword,
            Pkcs12Error::Malformed => Self::Malformed,
            Pkcs12Error::LegacyCipher => Self::LegacyCipher,
            Pkcs12Error::OverLimit => Self::OverLimit,
            Pkcs12Error::NoKey => Self::NoKey,
            Pkcs12Error::NoMatchingCertificate => Self::NoMatchingCertificate,
            Pkcs12Error::UnsupportedKey => Self::UnsupportedKey,
        }
    }
}

impl From<KeyOpsError> for SmimeFailure {
    fn from(e: KeyOpsError) -> Self {
        match e {
            KeyOpsError::Invalidated => Self::KeyInvalidated,
            KeyOpsError::AuthenticationRequired => Self::AuthenticationRequired,
            KeyOpsError::Unsupported => Self::KeyUnsupported,
            KeyOpsError::AliasMissing | KeyOpsError::Failed { .. } => Self::KeyStore,
        }
    }
}

/// Whose certificate it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SmimeCertificateSource {
    /// The account's own: its private key is in the keystore (see `has_key`).
    Own,
    /// A correspondent's.
    Peer,
}

/// One certificate as the settings UI lists it. No DER, no key material.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SmimeCertificate {
    /// SHA-256 of the certificate, upper-case hex (64 characters).
    pub fingerprint: String,
    /// Own or a correspondent's.
    pub source: SmimeCertificateSource,
    /// The subject, RFC 4514 form. Data from outside: shown as plain text.
    pub subject: String,
    /// The addresses it claims, lower-cased.
    pub addresses: Vec<String>,
    /// notBefore, unix seconds.
    pub not_before: i64,
    /// notAfter, unix seconds.
    pub not_after: i64,
    /// Whether its key may sign S/MIME.
    pub can_sign: bool,
    /// Whether mail may be encrypted to it.
    pub can_encrypt: bool,
    /// Whether the keystore holds its private key now: read at list time, never stored, so a
    /// database moved to another phone lists `false`.
    pub has_key: bool,
    /// Whether that key is inside secure hardware (StrongBox or the TEE); `false` without a key.
    pub hardware_backed: bool,
    /// When this install added it, unix seconds.
    pub added_at: i64,
}

fn record(keys: &ForeignSmimeKeys, row: SmimeCertRow) -> SmimeCertificate {
    let alias = smime::key_alias(row.account, &row.fingerprint);
    // Only an own certificate's key is ours to look up; a peer's never has one. Usable, not
    // just stored (#2452): an invalidated key is listed without a key, as the send sees it.
    // Only a definite "not usable" says so: a probe that fails (a busy StrongBox, a key that
    // wants the user) falls back to "stored", so a working key is never shown as missing and
    // offered for removal.
    let has_key = row.source == SmimeCertSource::Own
        && keys
            .key_usable(&alias)
            .or_else(|_| keys.key_present(&alias))
            .unwrap_or(false);
    SmimeCertificate {
        hardware_backed: has_key && keys.hardware_backed(&alias),
        has_key,
        source: match row.source {
            SmimeCertSource::Own => SmimeCertificateSource::Own,
            SmimeCertSource::Peer => SmimeCertificateSource::Peer,
        },
        fingerprint: row.fingerprint,
        subject: row.subject,
        addresses: row.addresses,
        not_before: row.not_before,
        not_after: row.not_after,
        can_sign: row.can_sign,
        can_encrypt: row.can_encrypt,
        added_at: row.added_at,
    }
}

/// Logs a failure by the call's name and its code only.
fn logged(call: &'static str, failure: SmimeFailure) -> SmimeFailure {
    tracing::debug!(call, ?failure, "smime call failed");
    failure
}

fn open(call: &'static str, db_path: &str) -> Result<Store, SmimeFailure> {
    Store::open(db_path).map_err(|_| logged(call, SmimeFailure::Storage))
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// Whether `fingerprint` is one `key_alias` could have been made from: 64 upper-case hex
/// characters. Anything else names no stored certificate.
fn is_fingerprint(fingerprint: &str) -> bool {
    fingerprint.len() == 64
        && fingerprint
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}

/// A debug build is signed with a public key (ADR 0011), so its data is readable by any debug
/// APK: it takes only a certificate whose every address is on an RFC 2606 test domain, and one
/// with at least one address (ADR 0010, as OpenPGP's `NotATestKey`).
fn is_test_certificate(addresses: &[String]) -> bool {
    !addresses.is_empty()
        && addresses
            .iter()
            .all(|a| mailcrane_core::pgp::is_test_user_id(a.as_bytes()))
}

/// The import itself, with the keystore and the build type given (tests pass both).
pub(crate) fn import_with(
    db_path: &str,
    keys: &ForeignSmimeKeys,
    account_id: i64,
    file: &[u8],
    password: &[u8],
    test_keys_only: bool,
    now: i64,
) -> Result<SmimeCertificate, SmimeFailure> {
    const CALL: &str = "smime_import_pkcs12";
    // The password's bytes pass through unchanged (no NFC/NFD normalising): the file's MAC was
    // made from the bytes its exporter used. Not UTF-8 can't be what any exporter took.
    let password = Zeroizing::new(String::from_utf8(password.to_vec()).map_err(|e| {
        // The rejected bytes are zeroed too, before the error is reported.
        let mut bytes = e.into_bytes();
        zeroize::Zeroize::zeroize(&mut bytes);
        logged(CALL, SmimeFailure::WrongPassword)
    })?);
    if test_keys_only {
        // A parse of its own, before any keystore or store write, to read the leaf's addresses.
        // The key it parsed is zeroed as `contents` drops at the end of this block.
        let contents =
            mailcrane_smime::pkcs12::parse(file, &password).map_err(|e| logged(CALL, e.into()))?;
        if !is_test_certificate(&contents.leaf.addresses) {
            return Err(logged(CALL, SmimeFailure::NotATestKey));
        }
    }
    let store = open(CALL, db_path)?;
    let info = smime::import_pkcs12(&store, keys, AccountId(account_id), file, &password, now)
        .map_err(|e| logged(CALL, (&e).into()))?;
    let row = store
        .smime_cert(AccountId(account_id), &info.fingerprint)
        .map_err(|_| logged(CALL, SmimeFailure::Storage))?
        .ok_or_else(|| logged(CALL, SmimeFailure::Storage))?;
    Ok(record(keys, row))
}

/// Imports a `.p12` for the account: its private key goes into the platform keystore under
/// `key_alias(account, fingerprint)` and its certificate into the store. `password` is the user's
/// bytes (UTF-8; anything else is `WrongPassword`); the app zeroes its own copy. Importing the
/// same file again keeps the stored key and restores a lost row. A debug build refuses a
/// certificate with an address off the RFC 2606 test domains (`NotATestKey`).
#[uniffi::export]
pub fn smime_import_pkcs12(
    db_path: String,
    account_id: i64,
    file: Vec<u8>,
    password: Vec<u8>,
) -> Result<SmimeCertificate, SmimeFailure> {
    // Into `Zeroizing` at once: the FFI's own transit copy can't be zeroed (ADR 0010).
    let password = Zeroizing::new(password);
    import_with(
        &db_path,
        &installed(),
        account_id,
        &file,
        &password,
        cfg!(debug_assertions),
        unix_now(),
    )
}

pub(crate) fn list_with(
    db_path: &str,
    keys: &ForeignSmimeKeys,
    account_id: i64,
) -> Result<Vec<SmimeCertificate>, SmimeFailure> {
    const CALL: &str = "smime_list_certificates";
    let store = open(CALL, db_path)?;
    let rows = smime::certificates(&store, AccountId(account_id))
        .map_err(|e| logged(CALL, (&e).into()))?;
    Ok(rows.into_iter().map(|row| record(keys, row)).collect())
}

/// The account's S/MIME certificates, its own first. `has_key` and `hardware_backed` are read
/// from the keystore now. An unknown account lists nothing.
#[uniffi::export]
pub fn smime_list_certificates(
    db_path: String,
    account_id: i64,
) -> Result<Vec<SmimeCertificate>, SmimeFailure> {
    list_with(&db_path, &installed(), account_id)
}

pub(crate) fn remove_with(
    db_path: &str,
    keys: &ForeignSmimeKeys,
    account_id: i64,
    fingerprint: &str,
) -> Result<bool, SmimeFailure> {
    const CALL: &str = "smime_remove_certificate";
    if !is_fingerprint(fingerprint) {
        return Ok(false);
    }
    let store = open(CALL, db_path)?;
    smime::delete_certificate(&store, keys, AccountId(account_id), fingerprint)
        .map_err(|e| logged(CALL, (&e).into()))
}

/// Removes one of the account's certificates and, for its own, the keystore key under its alias
/// (only this account's alias: the same certificate in another account keeps its key). Returns
/// whether a row was removed. A key deletion that fails is `KeyStore` with the row already gone;
/// [`smime_sweep_orphan_keys`] deletes the key later.
#[uniffi::export]
pub fn smime_remove_certificate(
    db_path: String,
    account_id: i64,
    fingerprint: String,
) -> Result<bool, SmimeFailure> {
    remove_with(&db_path, &installed(), account_id, &fingerprint)
}

pub(crate) fn sweep_with(db_path: &str, keys: &dyn SmimeKeyStore) -> Result<u32, SmimeFailure> {
    const CALL: &str = "smime_sweep_orphan_keys";
    let store = open(CALL, db_path)?;
    let n = smime::sweep_orphan_keys(&store, keys).map_err(|e| logged(CALL, (&e).into()))?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Deletes every S/MIME keystore key with no `own` certificate row (a removal whose key deletion
/// failed, a process killed mid-import), and never a key of any other name. Returns how many.
/// The app calls it at start-up, off the main thread.
#[uniffi::export]
pub fn smime_sweep_orphan_keys(db_path: String) -> Result<u32, SmimeFailure> {
    sweep_with(&db_path, &*installed())
}

#[cfg(test)]
thread_local! {
    /// The keystore an account removal on this thread uses instead of the installed one.
    pub(crate) static REMOVAL_KEYS: std::cell::RefCell<Option<Arc<dyn SmimeKeyStore>>> =
        const { std::cell::RefCell::new(None) };
}

/// After an account's row is deleted: deletes its S/MIME keystore keys, found by alias prefix.
/// Best effort: a failure (or no keys installed yet) is logged by code and never fails the
/// removal; [`smime_sweep_orphan_keys`] retries at the next start.
pub(crate) fn delete_removed_account_keys(account_id: i64) {
    #[cfg(test)]
    let keys: Arc<dyn SmimeKeyStore> = REMOVAL_KEYS
        .with(|k| k.borrow().clone())
        .unwrap_or_else(|| installed());
    #[cfg(not(test))]
    let keys: Arc<dyn SmimeKeyStore> = installed();
    if let Err(e) = smime::delete_account_keys(&*keys, AccountId(account_id)) {
        let failure = SmimeFailure::from(&e);
        tracing::warn!(
            account = account_id,
            ?failure,
            "couldn't delete a removed account's S/MIME keys"
        );
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::smime_keys::tests::{bridge, fixture, FakePlatformSmimeKeys};
    use crate::smime_keys::SmimeKeysError;
    use mailcrane_store::{NewAccount, Security};

    const PASSWORD: &[u8] = b"fixture-password";
    const NOW: i64 = 1_800_000_000;

    pub(crate) fn new_account(email: &str) -> NewAccount {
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

    struct Setup {
        _dir: tempfile::TempDir,
        db: String,
        store: Store,
        fake: Arc<FakePlatformSmimeKeys>,
        keys: ForeignSmimeKeys,
    }

    fn setup() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&db).unwrap();
        let fake = FakePlatformSmimeKeys::new(Vec::new());
        let keys = bridge(&fake);
        Setup {
            _dir: dir,
            db,
            store,
            fake,
            keys,
        }
    }

    fn oracle_fingerprint(name: &str) -> String {
        let text = String::from_utf8(fixture(&format!("{name}.expected"))).unwrap();
        text.lines()
            .find_map(|l| l.strip_prefix("sha256 Fingerprint="))
            .unwrap()
            .replace(':', "")
    }

    fn import(s: &Setup, account: AccountId, p12: &str) -> Result<SmimeCertificate, SmimeFailure> {
        import_with(
            &s.db,
            &s.keys,
            account.0,
            &fixture(p12),
            PASSWORD,
            true,
            NOW,
        )
    }

    #[test]
    fn an_import_stores_one_key_and_one_row_and_lists_without_der() {
        let s = setup();
        let a = s
            .store
            .insert_account(&new_account("alice@example.org"))
            .unwrap();
        let cert = import(&s, a, "alice-pbes2-aes.p12").unwrap();
        let fpr = oracle_fingerprint("alice");
        assert_eq!(cert.fingerprint, fpr);
        assert_eq!(cert.source, SmimeCertificateSource::Own);
        assert!(cert.has_key && cert.hardware_backed);
        assert!(cert.can_sign && cert.can_encrypt);
        assert_eq!(s.keys.aliases().unwrap(), [smime::key_alias(a, &fpr)]);
        assert_eq!(
            list_with(&s.db, &s.keys, a.0).unwrap(),
            std::slice::from_ref(&cert)
        );
        // Twice: the same key, one row.
        assert_eq!(
            import(&s, a, "alice-pbes2-aes.p12").unwrap().fingerprint,
            fpr
        );
        assert_eq!(s.keys.aliases().unwrap().len(), 1);
        // An EC key can sign, never encrypt.
        let carol = import(&s, a, "carol-p256.p12").unwrap();
        assert!(carol.can_sign && !carol.can_encrypt);
        // The key gone (a database on another phone): listed without it.
        s.fake.keys.delete_key(&smime::key_alias(a, &fpr)).unwrap();
        let listed = list_with(&s.db, &s.keys, a.0).unwrap();
        let alice = listed.iter().find(|c| c.fingerprint == fpr).unwrap();
        assert!(!alice.has_key && !alice.hardware_backed);
        // Nothing installed: listed, without keys.
        let none = crate::smime_keys::tests::not_installed();
        assert!(list_with(&s.db, &none, a.0)
            .unwrap()
            .iter()
            .all(|c| !c.has_key));
    }

    /// #2452: an invalidated key keeps its entry. It lists without a key (so the screen offers
    /// Remove), a second import keeps it rather than overwriting what it can't use, and once
    /// removed the same file imports a working key again.
    #[test]
    fn an_invalidated_key_lists_without_a_key_and_is_replaced_only_after_removal() {
        let s = setup();
        let a = s
            .store
            .insert_account(&new_account("alice@example.org"))
            .unwrap();
        let fpr = import(&s, a, "alice-pbes2-aes.p12").unwrap().fingerprint;
        let alias = smime::key_alias(a, &fpr);
        // A probe that can't answer is not "no key": the stored key is listed as there.
        for err in [
            SmimeKeysError::Failed {
                reason: "keystore".to_owned(),
            },
            SmimeKeysError::AuthenticationRequired,
        ] {
            s.fake.fail_usable_with(Some(err.clone()));
            let listed = list_with(&s.db, &s.keys, a.0).unwrap();
            assert!(
                listed[0].has_key,
                "{err:?}: a working key is listed as missing"
            );
        }
        s.fake.fail_usable_with(None);
        s.fake.invalidate(&alias);
        let listed = list_with(&s.db, &s.keys, a.0).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(!listed[0].has_key, "an invalidated key is listed as usable");
        // Still present for an import: the same outcome as any repeat import, no new key.
        assert_eq!(s.keys.key_present(&alias), Ok(true));
        let imports = |s: &Setup| {
            s.fake
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| **c == "import_private_key")
                .count()
        };
        let before = imports(&s);
        let again = import(&s, a, "alice-pbes2-aes.p12").unwrap();
        assert_eq!(again.fingerprint, fpr);
        assert!(!again.has_key);
        assert_eq!(imports(&s), before);
        // Removed, then imported again: a working key.
        assert_eq!(remove_with(&s.db, &s.keys, a.0, &fpr), Ok(true));
        assert!(s.keys.aliases().unwrap().is_empty());
        assert!(import(&s, a, "alice-pbes2-aes.p12").unwrap().has_key);
        assert_eq!(imports(&s), before + 1);
    }

    #[test]
    fn import_failures_map_to_codes_and_create_nothing() {
        let s = setup();
        let a = s
            .store
            .insert_account(&new_account("alice@example.org"))
            .unwrap();
        let p12 = fixture("alice-pbes2-aes.p12");
        let cases: [(&[u8], &[u8], SmimeFailure); 4] = [
            (&p12, b"wrong", SmimeFailure::WrongPassword),
            (&p12, b"\xff\xfe", SmimeFailure::WrongPassword),
            (b"not a p12", PASSWORD, SmimeFailure::Malformed),
            (&p12, b"", SmimeFailure::WrongPassword),
        ];
        for (file, password, want) in cases {
            for test_only in [true, false] {
                assert_eq!(
                    import_with(&s.db, &s.keys, a.0, file, password, test_only, NOW),
                    Err(want)
                );
            }
        }
        assert_eq!(
            import_with(&s.db, &s.keys, 4242, &p12, PASSWORD, false, NOW),
            Err(SmimeFailure::NoAccount)
        );
        let none = crate::smime_keys::tests::not_installed();
        assert_eq!(
            import_with(&s.db, &none, a.0, &p12, PASSWORD, false, NOW),
            Err(SmimeFailure::KeyStore)
        );
        assert!(s.keys.aliases().unwrap().is_empty());
        assert!(list_with(&s.db, &s.keys, a.0).unwrap().is_empty());
    }

    #[test]
    fn non_ascii_and_empty_passwords_pass_through_as_bytes() {
        let s = setup();
        let a = s
            .store
            .insert_account(&new_account("alice@example.org"))
            .unwrap();
        // Passed as the UTF-8 bytes the exporter used, not normalised.
        let got = import_with(
            &s.db,
            &s.keys,
            a.0,
            &fixture("alice-emoji-password.p12"),
            "pässwörd-🔒".as_bytes(),
            true,
            NOW,
        );
        assert!(got.is_ok(), "{got:?}");
        // The same characters decomposed (NFD) are other bytes: refused.
        let got = import_with(
            &s.db,
            &s.keys,
            a.0,
            &fixture("alice-emoji-password.p12"),
            "pa\u{308}sswo\u{308}rd-🔒".as_bytes(),
            true,
            NOW,
        );
        assert_eq!(got, Err(SmimeFailure::WrongPassword));
        let got = import_with(
            &s.db,
            &s.keys,
            a.0,
            &fixture("alice-empty-password.p12"),
            b"",
            true,
            NOW,
        );
        assert!(got.is_ok(), "{got:?}");
    }

    #[test]
    fn a_debug_build_takes_only_test_certificates() {
        assert!(is_test_certificate(&[
            "a@example.org".into(),
            "b@x.test".into()
        ]));
        assert!(!is_test_certificate(&[
            "a@example.org".into(),
            "b@gmail.com".into()
        ]));
        assert!(!is_test_certificate(&[]));
        // Every fixture is on example.org, so the check passes them; the export applies it in a
        // debug build only.
        let s = setup();
        let a = s
            .store
            .insert_account(&new_account("alice@example.org"))
            .unwrap();
        assert!(import(&s, a, "alice-pbes2-aes.p12").is_ok());
        assert_eq!(
            cfg!(debug_assertions),
            crate::pgp_keys::pgp_test_keys_only()
        );
    }

    #[test]
    fn removal_deletes_this_accounts_alias_only() {
        let s = setup();
        let a = s
            .store
            .insert_account(&new_account("a@example.org"))
            .unwrap();
        let b = s
            .store
            .insert_account(&new_account("b@example.org"))
            .unwrap();
        let fpr = import(&s, a, "alice-pbes2-aes.p12").unwrap().fingerprint;
        import(&s, b, "alice-pbes2-aes.p12").unwrap();
        // Not a fingerprint: nothing happens, no keystore call.
        let before = s.fake.calls.lock().unwrap().len();
        for bad in ["", "abc", &fpr.to_ascii_lowercase(), &format!("{fpr}-x")] {
            assert_eq!(remove_with(&s.db, &s.keys, a.0, bad), Ok(false));
        }
        assert_eq!(s.fake.calls.lock().unwrap().len(), before);
        assert_eq!(remove_with(&s.db, &s.keys, a.0, &fpr), Ok(true));
        assert_eq!(s.keys.aliases().unwrap(), [smime::key_alias(b, &fpr)]);
        assert_eq!(remove_with(&s.db, &s.keys, a.0, &fpr), Ok(false));
        // A refused key deletion: the row goes, the key stays for the sweep.
        s.fake.refuse_delete(Some(&format!("-{}-", b.0)));
        assert_eq!(
            remove_with(&s.db, &s.keys, b.0, &fpr),
            Err(SmimeFailure::KeyStore)
        );
        assert!(list_with(&s.db, &s.keys, b.0).unwrap().is_empty());
        assert_eq!(s.keys.aliases().unwrap().len(), 1);
        s.fake.refuse_delete(None);
        assert_eq!(sweep_with(&s.db, &s.keys), Ok(1));
        assert!(s.keys.aliases().unwrap().is_empty());
    }

    #[test]
    fn the_sweep_never_touches_another_name() {
        let s = setup();
        let a = s
            .store
            .insert_account(&new_account("a@example.org"))
            .unwrap();
        let fpr = import(&s, a, "alice-pbes2-aes.p12").unwrap().fingerprint;
        let contents =
            mailcrane_smime::pkcs12::parse(&fixture("carol-p256.p12"), "fixture-password").unwrap();
        for alias in [
            "mailcrane_secrets_v1".to_owned(),
            smime::key_alias(AccountId(77), &fpr),
        ] {
            s.fake
                .keys
                .import_private_key(
                    &alias,
                    contents.key.algorithm(),
                    contents.key.pkcs8_der(),
                    &[],
                )
                .unwrap();
        }
        assert_eq!(sweep_with(&s.db, &s.keys), Ok(1));
        let mut left = s.fake.keys.aliases().unwrap();
        left.sort();
        assert_eq!(
            left,
            [smime::key_alias(a, &fpr), "mailcrane_secrets_v1".to_owned()]
        );
        let none = crate::smime_keys::tests::not_installed();
        assert_eq!(sweep_with(&s.db, &none), Err(SmimeFailure::KeyStore));
    }

    #[test]
    fn removing_an_account_deletes_its_keys_and_never_anothers() {
        let s = setup();
        let a = s
            .store
            .insert_account(&new_account("a@example.org"))
            .unwrap();
        let b = s
            .store
            .insert_account(&new_account("b@example.org"))
            .unwrap();
        let fpr = import(&s, a, "alice-pbes2-aes.p12").unwrap().fingerprint;
        import(&s, a, "carol-p256.p12").unwrap();
        import(&s, b, "alice-pbes2-aes.p12").unwrap();
        let secrets = mailcrane_testkit::MemorySecretStore::new();
        REMOVAL_KEYS
            .with(|k| *k.borrow_mut() = Some(Arc::new(bridge(&s.fake)) as Arc<dyn SmimeKeyStore>));
        crate::account::remove_account_with(&s.db, &secrets, a.0).unwrap();
        assert_eq!(s.keys.aliases().unwrap(), [smime::key_alias(b, &fpr)]);
        // A refused key deletion never fails the removal; the sweep finds nothing to keep.
        import(&s, b, "carol-p256.p12").unwrap();
        s.fake.refuse_delete(Some("-"));
        crate::account::remove_account_with(&s.db, &secrets, b.0).unwrap();
        assert_eq!(s.keys.aliases().unwrap().len(), 2);
        s.fake.refuse_delete(None);
        REMOVAL_KEYS.with(|k| *k.borrow_mut() = None);
        assert_eq!(sweep_with(&s.db, &s.keys), Ok(2));
        // Nothing installed: the removal still succeeds.
        let c = s
            .store
            .insert_account(&new_account("c@example.org"))
            .unwrap();
        crate::account::remove_account_with(&s.db, &secrets, c.0).unwrap();
    }

    /// Every event and span field, at every level, from any target.
    #[derive(Default, Clone)]
    struct Everything(Arc<std::sync::Mutex<String>>);

    impl tracing::field::Visit for Everything {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            let mut out = self.0.lock().unwrap();
            out.push_str(&format!(" {}={:?}", field.name(), value));
        }
    }

    impl tracing::Subscriber for Everything {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, attrs: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            attrs.record(&mut self.clone());
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>) {
            values.record(&mut self.clone());
        }
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            event.record(&mut self.clone());
            self.0.lock().unwrap().push('\n');
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    #[test]
    fn no_password_reaches_a_log() {
        const MARKER: &str = "PASSWORD-MARKER";
        let s = setup();
        let a = s
            .store
            .insert_account(&new_account("a@example.org"))
            .unwrap();
        let p12 = fixture("alice-pbes2-aes.p12");
        let log = Everything::default();
        let results = tracing::subscriber::with_default(log.clone(), || {
            let none = crate::smime_keys::tests::not_installed();
            [
                import_with(&s.db, &s.keys, a.0, &p12, MARKER.as_bytes(), true, NOW),
                import_with(&s.db, &s.keys, a.0, &p12, MARKER.as_bytes(), false, NOW),
                import_with(&s.db, &none, a.0, &p12, PASSWORD, false, NOW),
                import_with(&s.db, &s.keys, a.0, &p12, PASSWORD, true, NOW),
            ]
        });
        assert_eq!(results[0], Err(SmimeFailure::WrongPassword));
        assert_eq!(results[2], Err(SmimeFailure::KeyStore));
        assert!(results[3].is_ok());
        let logged = log.0.lock().unwrap().clone();
        assert!(logged.contains("smime_import_pkcs12"), "{logged}");
        for secret in [MARKER, "fixture-password"] {
            assert!(!logged.contains(secret), "{logged}");
            assert!(!format!("{results:?}").contains(secret));
        }
    }
}
