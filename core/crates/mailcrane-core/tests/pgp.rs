//! OpenPGP keys in the store (#525, ADR 0010), with the in-memory platform key.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Mutex;

use mailcrane_core::pgp::{self, PgpError};
use mailcrane_core::secret_at_rest::{KeyState, KeyWrap, WrapError, WrapPolicy, Wrapped};
use mailcrane_store::Store;
use mailcrane_testkit::MemoryKeyWrap;
use zeroize::Zeroizing;

const NOW: i64 = 1_800_000_000;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Every byte the store wrote: the database and its WAL.
fn on_disk(dir: &std::path::Path) -> Vec<u8> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        all.extend(std::fs::read(entry.unwrap().path()).unwrap());
    }
    all
}

/// The same key without its revocation signatures, as someone on the path could send it.
fn strip_revocations(public: &[u8]) -> Vec<u8> {
    use ::pgp::composed::{Deserializable, SignedPublicKey};
    use ::pgp::ser::Serialize;
    let mut key = SignedPublicKey::from_bytes(std::io::Cursor::new(public)).unwrap();
    key.details.revocation_signatures.clear();
    key.to_bytes().unwrap()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// A "wrap" that stores the plaintext: the oracle must catch it.
struct PassThrough(Mutex<bool>);

impl KeyWrap for PassThrough {
    fn key_state(&self, _: WrapPolicy) -> Result<KeyState, WrapError> {
        Ok(if *self.0.lock().unwrap() {
            KeyState::Present
        } else {
            KeyState::Missing
        })
    }
    fn create_key(&self, _: WrapPolicy) -> Result<(), WrapError> {
        *self.0.lock().unwrap() = true;
        Ok(())
    }
    fn delete_key(&self, _: WrapPolicy) -> Result<(), WrapError> {
        *self.0.lock().unwrap() = false;
        Ok(())
    }
    fn wrap(&self, _: WrapPolicy, _: &[u8], plaintext: &[u8]) -> Result<Wrapped, WrapError> {
        Ok(Wrapped {
            nonce: vec![0; 12],
            ciphertext: plaintext.to_vec(),
        })
    }
    fn unwrap(
        &self,
        _: WrapPolicy,
        _: &[u8],
        _: &[u8],
        c: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, WrapError> {
        Ok(Zeroizing::new(c.to_vec()))
    }
}

/// Whether the unlocked secret key of `fingerprint` shows anywhere on disk: the whole packet, any
/// 24-byte window of it (the secret scalar sits in it), or an armored private key block.
fn plaintext_on_disk(
    dir: &std::path::Path,
    store: &Store,
    kw: &dyn KeyWrap,
    fingerprint: &str,
) -> bool {
    let secret = pgp::secret_key(store, kw, fingerprint).unwrap();
    let disk = on_disk(dir);
    let exposed = secret.expose();
    // Only the windows that are secret: the packet also holds the public key, which is stored in
    // the clear on purpose. There must be some, or the check would prove nothing.
    let public = secret.public_key_bytes().unwrap();
    let secret_windows: Vec<&[u8]> = exposed
        .windows(24)
        .step_by(4)
        .filter(|w| !contains(&public, w))
        .collect();
    assert!(secret_windows.len() > 4, "no secret-only bytes to look for");
    contains(&disk, exposed)
        || secret_windows.iter().any(|w| contains(&disk, w))
        || contains(&disk, b"PRIVATE KEY BLOCK")
}

#[test]
fn the_unlocked_secret_key_never_reaches_disk() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let fpr = pgp::generate(
        &store,
        &kw,
        "Alice <alice@example.org>",
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    let imported = pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    for f in [fpr, imported[0].clone()] {
        assert!(
            !plaintext_on_disk(dir.path(), &store, &kw, &f),
            "{f}'s secret is on disk in the clear"
        );
    }

    // The oracle itself works: a pass-through "wrap" is caught.
    let dir2 = tempfile::tempdir().unwrap();
    let store2 = Store::open(dir2.path().join("m.db")).unwrap();
    let leaky = PassThrough(Mutex::new(false));
    let fpr2 = pgp::generate(
        &store2,
        &leaky,
        "Bob <bob@example.org>",
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    assert!(plaintext_on_disk(dir2.path(), &store2, &leaky, &fpr2));
}

#[test]
fn a_secret_key_round_trips_across_a_reopen_and_signs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    let kw = MemoryKeyWrap::new();
    let fpr = {
        let store = Store::open(&path).unwrap();
        pgp::generate(
            &store,
            &kw,
            "Carol <carol@example.org>",
            None,
            WrapPolicy::ScreenLock,
            NOW,
        )
        .unwrap()
    };
    let store = Store::open(&path).unwrap();
    let listed = pgp::list(&store).unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].has_secret);
    let secret = pgp::secret_key(&store, &kw, &fpr).unwrap();
    let sig = secret.sign_detached(b"hello").unwrap();
    let public = store.pgp_key(&fpr).unwrap().unwrap().public_key;
    mailcrane_pgp::verify_detached(&public, b"hello", &sig).unwrap();
    assert!(pgp::export_public(&store, &fpr)
        .unwrap()
        .contains("BEGIN PGP PUBLIC KEY BLOCK"));
}

#[test]
fn a_blob_copied_onto_another_key_does_not_unwrap() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let a = pgp::generate(
        &store,
        &kw,
        "A <a@example.org>",
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    let b = pgp::generate(
        &store,
        &kw,
        "B <b@example.org>",
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    let a_blob = store.pgp_key(&a).unwrap().unwrap().wrapped.unwrap();
    store.set_pgp_wrapped_private(&b, &a_blob).unwrap();
    assert!(matches!(
        pgp::secret_key(&store, &kw, &b),
        Err(PgpError::SecretDamaged)
    ));
}

#[test]
fn a_stripped_copy_imported_later_keeps_the_stored_revocation() {
    // #824 review: the caller merges before the store's upsert.
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let fprs = pgp::import(
        &store,
        &kw,
        &fixture("erin-revoked.pub.asc"),
        None,
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    let revoked = store.pgp_key(&fprs[0]).unwrap().unwrap().public_key;
    let stripped = strip_revocations(&revoked);
    assert!(!mailcrane_pgp::public_key_info(&stripped).unwrap().revoked);
    pgp::import(&store, &kw, &stripped, None, None, WrapPolicy::Plain, NOW).unwrap();
    let after = pgp::list(&store).unwrap();
    assert!(
        after[0].info.revoked,
        "the stripped copy erased the revocation"
    );
}

#[test]
fn a_wrong_passphrase_or_a_stub_imports_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let bob = fixture("bob-rsa.sec-protected.asc");
    assert!(matches!(
        pgp::import(
            &store,
            &kw,
            &bob,
            Some(b"wrong"),
            None,
            WrapPolicy::Plain,
            NOW
        ),
        Err(PgpError::Key(mailcrane_pgp::KeyError::WrongPassphrase))
    ));
    assert!(matches!(
        pgp::import(
            &store,
            &kw,
            &fixture("alice.sec-subkeys-only.asc"),
            None,
            None,
            WrapPolicy::Plain,
            NOW
        ),
        Err(PgpError::Key(mailcrane_pgp::KeyError::StubbedSecret))
    ));
    assert!(pgp::list(&store).unwrap().is_empty());
    pgp::import(
        &store,
        &kw,
        &bob,
        Some(b"correct horse example"),
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    assert!(pgp::list(&store).unwrap()[0].has_secret);
}

#[test]
fn a_lost_platform_key_makes_the_secret_keys_unavailable_until_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let fpr = pgp::generate(
        &store,
        &kw,
        "Dana <dana@example.org>",
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    kw.remove_key(WrapPolicy::Plain);
    assert!(matches!(
        pgp::secret_key(&store, &kw, &fpr),
        Err(PgpError::KeysUnavailable)
    ));
    // A new key can't be wrapped while the lost ones are stored...
    assert!(matches!(
        pgp::generate(
            &store,
            &kw,
            "Dana <dana@example.org>",
            None,
            WrapPolicy::Plain,
            NOW
        ),
        Err(PgpError::KeysUnavailable)
    ));
    // ...until they're cleared; their public parts stay.
    assert_eq!(pgp::remove_unusable_secret_keys(&store, &kw).unwrap(), 1);
    assert!(!pgp::list(&store).unwrap()[0].has_secret);
    pgp::generate(
        &store,
        &kw,
        "Dana <dana@example.org>",
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
}
