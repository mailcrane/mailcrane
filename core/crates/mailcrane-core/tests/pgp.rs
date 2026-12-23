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

/// Wraps nothing: every wrap needs the screen lock first. Counts unwraps.
struct NeedsScreenLock(Mutex<usize>);

impl KeyWrap for NeedsScreenLock {
    fn key_state(&self, _: WrapPolicy) -> Result<KeyState, WrapError> {
        Ok(KeyState::Present)
    }
    fn create_key(&self, _: WrapPolicy) -> Result<(), WrapError> {
        Ok(())
    }
    fn delete_key(&self, _: WrapPolicy) -> Result<(), WrapError> {
        Ok(())
    }
    fn wrap(&self, _: WrapPolicy, _: &[u8], _: &[u8]) -> Result<Wrapped, WrapError> {
        Err(WrapError::AuthenticationRequired)
    }
    fn unwrap(
        &self,
        _: WrapPolicy,
        _: &[u8],
        _: &[u8],
        _: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, WrapError> {
        *self.0.lock().unwrap() += 1;
        Err(WrapError::AuthenticationRequired)
    }
}

/// A key revocation by the key itself, added to its public part (binary).
fn revoked_public(secret: &mailcrane_pgp::SecretKeyMaterial) -> Vec<u8> {
    use ::pgp::composed::{Deserializable, SignedSecretKey};
    use ::pgp::crypto::hash::HashAlgorithm;
    use ::pgp::packet::{SignatureConfig, SignatureType, Subpacket, SubpacketData};
    use ::pgp::ser::Serialize;
    use ::pgp::types::{KeyDetails, Password, Timestamp};
    let key = SignedSecretKey::from_bytes(std::io::Cursor::new(secret.expose())).unwrap();
    let mut config = SignatureConfig::v4(
        SignatureType::KeyRevocation,
        key.primary_key.algorithm(),
        HashAlgorithm::Sha256,
    );
    config.hashed_subpackets = vec![
        Subpacket::regular(SubpacketData::SignatureCreationTime(Timestamp::now())).unwrap(),
        Subpacket::regular(SubpacketData::IssuerFingerprint(
            key.primary_key.fingerprint(),
        ))
        .unwrap(),
    ];
    let sig = config
        .sign_key(
            &key.primary_key,
            &Password::empty(),
            key.primary_key.public_key(),
        )
        .unwrap();
    let mut public = key.to_public_key();
    public.details.revocation_signatures.push(sig);
    public.to_bytes().unwrap()
}

#[test]
fn an_import_that_fails_part_way_stores_nothing() {
    // #857 review: a keyring of a public key, then a secret key whose wrap fails
    // (the screen lock is needed). Before, the public key was already stored.
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let secret = mailcrane_pgp::generate("Fay <fay@example.org>").unwrap();
    let mut keyring = fixture("alice.pub.gpg");
    keyring.extend_from_slice(secret.expose());
    let kw = NeedsScreenLock(Mutex::new(0));
    assert!(matches!(
        pgp::import(
            &store,
            &kw,
            &keyring,
            None,
            None,
            WrapPolicy::ScreenLock,
            NOW
        ),
        Err(PgpError::AuthenticationRequired)
    ));
    assert!(pgp::list(&store).unwrap().is_empty(), "nothing stored");
    // With a working platform key, the same keyring stores both.
    let kw = MemoryKeyWrap::new();
    let fprs = pgp::import(&store, &kw, &keyring, None, None, WrapPolicy::Plain, NOW).unwrap();
    assert_eq!(fprs.len(), 2);
    assert_eq!(pgp::list(&store).unwrap().len(), 2);
}

#[test]
fn an_older_secret_backup_does_not_hide_a_stored_revocation() {
    // #857 review: the public row knew the key was revoked; importing an older
    // secret backup (no revocation) must not leave an unwrapped key saying otherwise.
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let secret = mailcrane_pgp::generate("Gus <gus@example.org>").unwrap();
    let fpr = secret.info().fingerprint.clone();
    pgp::import(
        &store,
        &kw,
        secret.expose(),
        None,
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    pgp::import(
        &store,
        &kw,
        &revoked_public(&secret),
        None,
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    assert!(pgp::list(&store).unwrap()[0].info.revoked);
    // The old backup again.
    pgp::import(
        &store,
        &kw,
        secret.expose(),
        None,
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    assert!(pgp::list(&store).unwrap()[0].info.revoked);
    assert!(
        pgp::secret_key(&store, &kw, &fpr).unwrap().info().revoked,
        "the unwrapped key says what the stored row says"
    );
}

#[test]
fn a_row_that_no_longer_parses_is_still_listed() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    store
        .upsert_pgp_public_key(&mailcrane_store::PgpKeyRow {
            fingerprint: "ABCD".repeat(10),
            key_version: 4,
            public_key: b"not a key any more".to_vec(),
            primary_user_id: None,
            created_at: 5,
            added_at: NOW,
            account: None,
            wrapped: None,
        })
        .unwrap();
    let listed = pgp::list(&store).unwrap();
    assert_eq!(listed.len(), 1);
    assert!(!listed[0].readable);
    assert_eq!(listed[0].info.fingerprint, "ABCD".repeat(10));
    assert!(listed[0].info.user_ids.is_empty() && !listed[0].info.can_sign);
    assert!(pgp::delete(&store, &"ABCD".repeat(10)).unwrap());
}

#[test]
fn clearing_unusable_keys_unwraps_nothing() {
    // #857 review: only the platform key's state is asked; no key is decrypted
    // and no screen-lock prompt is raised.
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let memory = MemoryKeyWrap::new();
    pgp::generate(
        &store,
        &memory,
        "Hal <hal@example.org>",
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    let counting = NeedsScreenLock(Mutex::new(0));
    assert_eq!(
        pgp::remove_unusable_secret_keys(&store, &counting).unwrap(),
        0
    );
    assert_eq!(*counting.0.lock().unwrap(), 0, "no unwrap");
    assert!(pgp::list(&store).unwrap()[0].has_secret);
}

#[test]
fn debug_builds_refuse_real_addresses_in_generate_and_in_unsigned_user_ids() {
    if !cfg!(debug_assertions) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    assert!(matches!(
        pgp::generate(
            &store,
            &kw,
            "Real <someone@gmail.com>",
            None,
            WrapPolicy::Plain,
            NOW
        ),
        Err(PgpError::NotATestKey)
    ));
    // A user id the key holder never signed (here carrying another key's signature) never counts
    // in the key's info, but it's in the bytes all the same.
    use ::pgp::composed::{Deserializable, SignedPublicKey};
    use ::pgp::ser::Serialize;
    use ::pgp::types::{PacketHeaderVersion, SignedUser};
    let mut key =
        SignedPublicKey::from_bytes(std::io::Cursor::new(fixture("alice.pub.gpg"))).unwrap();
    let id =
        ::pgp::packet::UserId::from_str(PacketHeaderVersion::New, "Someone <someone@gmail.com>")
            .unwrap();
    let carol_bytes = mailcrane_pgp::parse_keys(&fixture("carol-sign-only.pub.asc")).unwrap()[0]
        .public_key_bytes()
        .unwrap();
    let carol = SignedPublicKey::from_bytes(std::io::Cursor::new(carol_bytes)).unwrap();
    let foreign = carol.details.users[0].signatures[0].clone();
    key.details.users.push(SignedUser::new(id, vec![foreign]));
    assert!(matches!(
        pgp::import(
            &store,
            &kw,
            &key.to_bytes().unwrap(),
            None,
            None,
            WrapPolicy::Plain,
            NOW
        ),
        Err(PgpError::NotATestKey)
    ));
    assert!(pgp::list(&store).unwrap().is_empty());
}

/// #1666 self-review: the key limit counts every input of `import_all` together, so files each
/// under it can't add up past it, and nothing is stored.
#[test]
fn import_all_limits_the_keys_of_all_inputs_together() {
    let store = Store::open_in_memory().unwrap();
    let kw = MemoryKeyWrap::new();
    let half = fixture("alice.pub.gpg").repeat(mailcrane_pgp::MAX_KEYS / 2 + 1);
    pgp::import(&store, &kw, &half, None, None, WrapPolicy::Plain, NOW).unwrap();
    let store = Store::open_in_memory().unwrap();
    assert!(matches!(
        pgp::import_all(
            &store,
            &kw,
            &[&half, &half],
            None,
            None,
            WrapPolicy::Plain,
            NOW
        ),
        Err(PgpError::Key(mailcrane_pgp::KeyError::TooManyKeys { .. }))
    ));
    assert!(pgp::list(&store).unwrap().is_empty(), "nothing stored");
}

/// #2659: a later public copy of the same key in one import (here a second input of
/// `import_all`) is merged before the secret is wrapped, so the unwrapped key says what the stored
/// row says; the order of the inputs doesn't matter, and both happen in one write.
#[test]
fn a_later_public_copy_in_the_same_import_reaches_the_wrapped_secret() {
    let secret = mailcrane_pgp::generate("Hal <hal@example.org>").unwrap();
    let fpr = secret.info().fingerprint.clone();
    let revoked = revoked_public(&secret);
    let secret_first: [&[u8]; 2] = [secret.expose(), &revoked];
    let public_first: [&[u8]; 2] = [&revoked, secret.expose()];
    for inputs in [secret_first, public_first] {
        let store = Store::open_in_memory().unwrap();
        let kw = MemoryKeyWrap::new();
        let fprs =
            pgp::import_all(&store, &kw, &inputs, None, None, WrapPolicy::Plain, NOW).unwrap();
        assert_eq!(fprs, std::slice::from_ref(&fpr));
        assert!(pgp::list(&store).unwrap()[0].info.revoked, "the stored row");
        assert!(
            pgp::secret_key(&store, &kw, &fpr).unwrap().info().revoked,
            "the unwrapped key says what the stored row says"
        );
    }
}

/// #2659: two copies of the same secret in one import, the public copy with the revocation
/// between them: the secret stored is wrapped from the final merged key either way.
#[test]
fn two_secret_copies_around_a_public_copy_store_one_merged_secret() {
    let secret = mailcrane_pgp::generate("Ida <ida@example.org>").unwrap();
    let fpr = secret.info().fingerprint.clone();
    let revoked = revoked_public(&secret);
    let store = Store::open_in_memory().unwrap();
    let kw = MemoryKeyWrap::new();
    let inputs: [&[u8]; 3] = [secret.expose(), &revoked, secret.expose()];
    pgp::import_all(&store, &kw, &inputs, None, None, WrapPolicy::Plain, NOW).unwrap();
    assert_eq!(pgp::list(&store).unwrap().len(), 1);
    assert!(pgp::secret_key(&store, &kw, &fpr).unwrap().info().revoked);
}

/// A newer public copy of `secret`'s key, signed by the key itself: a second user ID, and a newer
/// certification of the primary user ID that sets the key to expire `expires_in` seconds after its
/// creation (a renewal).
fn renewed_public(
    secret: &mailcrane_pgp::SecretKeyMaterial,
    extra_id: &str,
    expires_in: u32,
) -> Vec<u8> {
    use ::pgp::composed::{Deserializable, SignedSecretKey};
    use ::pgp::crypto::hash::HashAlgorithm;
    use ::pgp::packet::{SignatureConfig, SignatureType, Subpacket, SubpacketData};
    use ::pgp::ser::Serialize;
    use ::pgp::types::{Duration, KeyDetails, PacketHeaderVersion, Password, Tag, Timestamp};
    let key = SignedSecretKey::from_bytes(std::io::Cursor::new(secret.expose())).unwrap();
    let mut public = key.to_public_key();
    let extra = ::pgp::packet::UserId::from_str(PacketHeaderVersion::New, extra_id)
        .unwrap()
        .sign(
            rand::rngs::OsRng,
            &key.primary_key,
            key.primary_key.public_key(),
            &Password::empty(),
        )
        .unwrap();
    public.details.users.push(extra);
    let later = key.primary_key.created_at().as_secs() + 100;
    let mut config = SignatureConfig::v4(
        SignatureType::CertPositive,
        key.primary_key.algorithm(),
        HashAlgorithm::Sha256,
    );
    config.hashed_subpackets = vec![
        Subpacket::regular(SubpacketData::SignatureCreationTime(Timestamp::from_secs(
            later,
        )))
        .unwrap(),
        Subpacket::regular(SubpacketData::IssuerFingerprint(
            key.primary_key.fingerprint(),
        ))
        .unwrap(),
        Subpacket::regular(SubpacketData::IsPrimary(true)).unwrap(),
        Subpacket::regular(SubpacketData::KeyExpirationTime(Duration::from_secs(
            expires_in,
        )))
        .unwrap(),
    ];
    let primary_id = public.details.users[0].id.clone();
    let renewal = config
        .sign_certification(
            &key.primary_key,
            key.primary_key.public_key(),
            &Password::empty(),
            Tag::UserId,
            &primary_id,
        )
        .unwrap();
    public.details.users[0].signatures.push(renewal);
    public.to_bytes().unwrap()
}

/// Imports `secret`, then `public` alone, as two separate imports.
fn secret_then_public(store: &Store, kw: &dyn KeyWrap, secret: &[u8], public: &[u8]) {
    for input in [secret, public] {
        pgp::import(store, kw, input, None, None, WrapPolicy::Plain, NOW).unwrap();
    }
}

/// #2664: a revocation a later, separate public-only import brings reaches the unwrapped secret
/// key, as it reaches the key list.
#[test]
fn a_later_public_only_import_reaches_the_secret_key() {
    let secret = mailcrane_pgp::generate("Jan <jan@example.org>").unwrap();
    let fpr = secret.info().fingerprint.clone();
    let store = Store::open_in_memory().unwrap();
    let kw = MemoryKeyWrap::new();
    secret_then_public(&store, &kw, secret.expose(), &revoked_public(&secret));
    assert!(pgp::list(&store).unwrap()[0].info.revoked, "the stored row");
    let unwrapped = pgp::secret_key(&store, &kw, &fpr).unwrap();
    assert!(unwrapped.info().revoked, "the unwrapped key");
    // It still signs and holds its secret subkey.
    assert!(unwrapped.sign_detached(b"x").is_ok());
    assert_eq!(unwrapped.info().can_encrypt, secret.info().can_encrypt);
}

/// #2664: a user ID and a renewed expiry from a later public-only import reach the unwrapped secret
/// key too.
#[test]
fn a_later_user_id_and_renewal_reach_the_secret_key() {
    let secret = mailcrane_pgp::generate("Kay <kay@example.org>").unwrap();
    let fpr = secret.info().fingerprint.clone();
    let store = Store::open_in_memory().unwrap();
    let kw = MemoryKeyWrap::new();
    let renewed = renewed_public(&secret, "Kay Two <kay2@example.org>", 86_400);
    secret_then_public(&store, &kw, secret.expose(), &renewed);
    let listed = pgp::list(&store).unwrap().remove(0).info;
    let unwrapped = pgp::secret_key(&store, &kw, &fpr).unwrap();
    let info = unwrapped.info();
    assert!(info
        .user_ids
        .contains(&b"Kay Two <kay2@example.org>".to_vec()));
    assert_eq!(info.expires_at, Some(info.created_at + 86_400));
    assert_eq!(info.user_ids, listed.user_ids);
    assert_eq!(info.expires_at, listed.expires_at);
}

/// #2664: a stored public row that is another key's is refused, never mixed into the secret.
#[test]
fn a_public_row_of_another_key_is_refused_on_read() {
    let secret = mailcrane_pgp::generate("Lou <lou@example.org>").unwrap();
    let other = mailcrane_pgp::generate("Max <max@example.org>").unwrap();
    let fpr = secret.info().fingerprint.clone();
    let store = Store::open_in_memory().unwrap();
    let kw = MemoryKeyWrap::new();
    pgp::import(
        &store,
        &kw,
        secret.expose(),
        None,
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    let mut row = store.pgp_key(&fpr).unwrap().unwrap();
    row.public_key = other.public_key_bytes().unwrap();
    store.upsert_pgp_public_key(&row).unwrap();
    assert!(store.pgp_key(&fpr).unwrap().unwrap().wrapped.is_some());
    assert!(matches!(
        pgp::secret_key(&store, &kw, &fpr),
        Err(PgpError::SecretDamaged)
    ));
}

/// #2664: a stored public row that no longer parses leaves the unwrapped key as it was wrapped.
#[test]
fn a_public_row_that_does_not_parse_leaves_the_secret_as_wrapped() {
    let secret = mailcrane_pgp::generate("Ned <ned@example.org>").unwrap();
    let fpr = secret.info().fingerprint.clone();
    let store = Store::open_in_memory().unwrap();
    let kw = MemoryKeyWrap::new();
    pgp::import(
        &store,
        &kw,
        secret.expose(),
        None,
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    let mut row = store.pgp_key(&fpr).unwrap().unwrap();
    row.public_key = b"not a key".to_vec();
    store.upsert_pgp_public_key(&row).unwrap();
    let unwrapped = pgp::secret_key(&store, &kw, &fpr).unwrap();
    assert_eq!(unwrapped.info(), secret.info());
}
