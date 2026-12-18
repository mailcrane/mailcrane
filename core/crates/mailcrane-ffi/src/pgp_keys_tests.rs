//! Tests for the key calls (#2030), over the GnuPG-made fixtures in `tests/fixtures/pgp/`, with
//! `MemoryKeyWrap` passed to the internal functions (the global key-wrap slot stays empty).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Mutex;

use mailcrane_store::{NewAccount, Security};
use mailcrane_testkit::MemoryKeyWrap;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

use super::*;

/// bob's, in `make-fixtures.sh`: test data, not a secret.
const BOB_PASSPHRASE: &[u8] = b"correct horse example";
const EXPORT_PASSPHRASE: &[u8] = b"example export passphrase";

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// A fingerprint from `fingerprints.txt`, the oracle GnuPG wrote.
fn expected_fingerprint(who: &str) -> String {
    String::from_utf8(fixture("fingerprints.txt"))
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix(who)?.strip_prefix(' ').map(str::to_owned))
        .unwrap_or_else(|| panic!("{who} not in fingerprints.txt"))
}

fn database() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("k.db").to_string_lossy().into_owned();
    (dir, path)
}

fn account(path: &str) -> i64 {
    Store::open(path)
        .unwrap()
        .insert_account(&NewAccount {
            display_name: "Ann".into(),
            email: "ann@example.org".into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "ann".into(),
        })
        .unwrap()
        .0
}

/// `MemoryKeyWrap` whose screen-lock policy needs a recent unlock until `unlock` is called.
#[derive(Default)]
struct NeedsUnlock {
    memory: MemoryKeyWrap,
    unlocked: Mutex<bool>,
}

impl NeedsUnlock {
    fn check(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        if policy == WrapPolicy::ScreenLock && !*self.unlocked.lock().unwrap() {
            return Err(WrapError::AuthenticationRequired);
        }
        Ok(())
    }
}

impl KeyWrap for NeedsUnlock {
    fn key_state(&self, policy: WrapPolicy) -> Result<KeyState, WrapError> {
        self.memory.key_state(policy)
    }
    fn create_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.memory.create_key(policy)
    }
    fn delete_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.memory.delete_key(policy)
    }
    fn wrap(&self, policy: WrapPolicy, aad: &[u8], plaintext: &[u8]) -> Result<Wrapped, WrapError> {
        self.check(policy)?;
        self.memory.wrap(policy, aad, plaintext)
    }
    fn unwrap(
        &self,
        policy: WrapPolicy,
        aad: &[u8],
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, WrapError> {
        self.check(policy)?;
        self.memory.unwrap(policy, aad, nonce, ciphertext)
    }
}

/// `MemoryKeyWrap` that panics if anything is unwrapped.
#[derive(Default)]
struct NeverUnwraps(MemoryKeyWrap);

impl KeyWrap for NeverUnwraps {
    fn key_state(&self, policy: WrapPolicy) -> Result<KeyState, WrapError> {
        self.0.key_state(policy)
    }
    fn create_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.0.create_key(policy)
    }
    fn delete_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.0.delete_key(policy)
    }
    fn wrap(&self, policy: WrapPolicy, aad: &[u8], plaintext: &[u8]) -> Result<Wrapped, WrapError> {
        self.0.wrap(policy, aad, plaintext)
    }
    fn unwrap(
        &self,
        _: WrapPolicy,
        _: &[u8],
        _: &[u8],
        _: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, WrapError> {
        panic!("listing must never unwrap");
    }
}

#[test]
fn test_keys_only_follows_the_build_type() {
    assert_eq!(pgp_test_keys_only(), cfg!(debug_assertions));
}

#[test]
fn the_whole_loop_preview_import_list_export_delete() {
    let (_dir, path) = database();
    let id = account(&path);
    let kw = MemoryKeyWrap::new();
    let alice = expected_fingerprint("alice");
    let bob = expected_fingerprint("bob");

    let preview = pgp_preview_keys(fixture("alice.sec.asc")).unwrap();
    assert_eq!(preview.len(), 1);
    assert_eq!(preview[0].fingerprint, alice);
    assert_eq!(preview[0].user_ids, ["Alice Example <alice@example.org>"]);
    assert_eq!(preview[0].secret, PgpSecretKind::Unlocked);
    assert!(preview[0].can_encrypt && preview[0].can_sign && !preview[0].revoked);
    let preview = pgp_preview_keys(fixture("bob-rsa.sec-protected.asc")).unwrap();
    assert_eq!(preview[0].secret, PgpSecretKind::Locked);
    assert_eq!(
        pgp_preview_keys(fixture("alice.pub.asc")).unwrap()[0].secret,
        PgpSecretKind::None
    );
    // Previewing stores nothing.
    assert!(pgp_list_keys(path.clone()).unwrap().is_empty());

    let imported = import_keys(Some(&kw), &path, id, &fixture("alice.sec.asc"), None).unwrap();
    assert_eq!(
        imported,
        [ImportedKey {
            fingerprint: alice.clone(),
            has_secret: true
        }]
    );
    let bob_key = fixture("bob-rsa.sec-protected.asc");
    assert_eq!(
        import_keys(Some(&kw), &path, id, &bob_key, None),
        Err(PgpFailure::PassphraseRequired)
    );
    assert_eq!(
        import_keys(Some(&kw), &path, id, &bob_key, Some(b"wrong passphrase")),
        Err(PgpFailure::WrongPassphrase)
    );
    import_keys(Some(&kw), &path, id, &bob_key, Some(BOB_PASSPHRASE)).unwrap();

    let listed = list_keys(Some(&kw), &path).unwrap();
    let mut fingerprints: Vec<_> = listed.iter().map(|k| k.fingerprint.clone()).collect();
    fingerprints.sort();
    let mut want = vec![alice.clone(), bob.clone()];
    want.sort();
    assert_eq!(fingerprints, want);
    for key in &listed {
        assert_eq!(key.source, PgpKeySource::Mine);
        assert_eq!(key.secret, PgpSecretState::Present);
        assert_eq!(key.protection, Some(PgpProtection::Plain));
        assert_eq!(key.account_id, Some(id));
        assert!(key.readable);
    }
    let a = listed.iter().find(|k| k.fingerprint == alice).unwrap();
    assert_eq!(a.addresses, ["alice@example.org"]);
    assert_eq!(
        a.primary_user_id.as_deref(),
        Some("Alice Example <alice@example.org>")
    );

    let public = pgp_export_public_key(path.clone(), alice.clone()).unwrap();
    let again = pgp_preview_keys(public.into_bytes()).unwrap();
    assert_eq!(again[0].fingerprint, alice);
    assert_eq!(again[0].secret, PgpSecretKind::None);

    let locked = export_secret_key(Some(&kw), &path, &alice, EXPORT_PASSPHRASE).unwrap();
    assert_eq!(
        pgp_preview_keys(locked.clone()).unwrap()[0].secret,
        PgpSecretKind::Locked
    );
    let (_other_dir, other) = database();
    let other_id = account(&other);
    assert_eq!(
        import_keys(
            Some(&kw),
            &other,
            other_id,
            &locked,
            Some(EXPORT_PASSPHRASE)
        )
        .unwrap(),
        [ImportedKey {
            fingerprint: alice.clone(),
            has_secret: true
        }]
    );

    assert_eq!(pgp_delete_key(path.clone(), alice.clone()), Ok(true));
    assert_eq!(pgp_delete_key(path.clone(), alice), Ok(false));
    assert_eq!(pgp_delete_key(path.clone(), bob), Ok(true));
    assert!(pgp_list_keys(path).unwrap().is_empty());
}

#[test]
fn a_secret_export_needs_a_secret_part_and_an_acceptable_passphrase() {
    let (_dir, path) = database();
    let id = account(&path);
    let kw = MemoryKeyWrap::new();
    let alice = expected_fingerprint("alice");
    import_keys(Some(&kw), &path, id, &fixture("alice.pub.asc"), None).unwrap();
    assert_eq!(
        export_secret_key(Some(&kw), &path, &alice, EXPORT_PASSPHRASE),
        Err(PgpFailure::NotFound)
    );
    import_keys(Some(&kw), &path, id, &fixture("alice.sec.asc"), None).unwrap();
    for (pass, want) in [
        (&b""[..], PgpFailure::PassphraseEmpty),
        (&b"1234567"[..], PgpFailure::PassphraseTooShort),
        (&[b'p'; 1025][..], PgpFailure::PassphraseTooLong),
    ] {
        assert_eq!(export_secret_key(Some(&kw), &path, &alice, pass), Err(want));
    }
    assert!(export_secret_key(Some(&kw), &path, &alice, &[b'p'; 1024]).is_ok());
}

#[test]
fn without_a_key_wrap_installed_nothing_is_stored_and_the_failure_says_so() {
    let (_dir, path) = database();
    let id = account(&path);
    assert_eq!(
        import_keys(None, &path, id, &fixture("alice.sec.asc"), None),
        Err(PgpFailure::KeyWrapNotInstalled)
    );
    assert_eq!(
        generate_key(None, &path, id, "ann@example.org", "Ann"),
        Err(PgpFailure::KeyWrapNotInstalled)
    );
    assert!(pgp_list_keys(path.clone()).unwrap().is_empty());
    // What needs no key wrap works without one.
    assert_eq!(
        import_keys(None, &path, id, &fixture("alice.pub.asc"), None).map(|k| k.len()),
        Ok(1)
    );
    assert_eq!(set_screen_lock(None, &path, id, true), Ok(()));
    // A failure the key wrap wasn't asked about keeps its own code.
    assert_eq!(
        import_keys(None, &path, id, b"", None),
        Err(PgpFailure::Malformed)
    );
    // The real global slot is empty in tests.
    assert_eq!(
        pgp_generate_key(path.clone(), id, "ann@example.org".into(), "Ann".into()),
        Err(PgpFailure::KeyWrapNotInstalled)
    );
}

#[test]
fn generate_takes_only_the_accounts_addresses() {
    let (_dir, path) = database();
    let id = account(&path);
    let kw = MemoryKeyWrap::new();
    assert_eq!(
        generate_key(Some(&kw), &path, id, "eve@example.net", "Eve"),
        Err(PgpFailure::UnknownAddress)
    );
    assert_eq!(
        generate_key(Some(&kw), &path, id + 1, "ann@example.org", "Ann"),
        Err(PgpFailure::NotFound)
    );
    let fp = generate_key(Some(&kw), &path, id, "ANN@example.org", "Ann <x>\n").unwrap();
    let listed = list_keys(Some(&kw), &path).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].fingerprint, fp);
    assert_eq!(listed[0].user_ids, ["Ann x <ann@example.org>"]);
    assert_eq!(listed[0].source, PgpKeySource::Mine);
}

#[test]
fn listing_never_unwraps_and_shows_lost_keys_as_unavailable() {
    let (_dir, path) = database();
    let id = account(&path);
    let kw = NeverUnwraps::default();
    import_keys(Some(&kw), &path, id, &fixture("alice.sec.asc"), None).unwrap();
    import_keys(Some(&kw), &path, id, &fixture("bob-rsa.pub.asc"), None).unwrap();
    let secret_of = |kw: Option<&dyn KeyWrap>| {
        let mut v: Vec<_> = list_keys(kw, &path)
            .unwrap()
            .into_iter()
            .map(|k| (k.source, k.secret, k.protection))
            .collect();
        v.sort_by_key(|(s, _, _)| *s == PgpKeySource::Imported);
        v
    };
    assert_eq!(
        secret_of(Some(&kw)),
        [
            (
                PgpKeySource::Mine,
                PgpSecretState::Present,
                Some(PgpProtection::Plain)
            ),
            (PgpKeySource::Imported, PgpSecretState::None, None),
        ]
    );
    kw.0.invalidate(WrapPolicy::Plain);
    assert_eq!(secret_of(Some(&kw))[0].1, PgpSecretState::Unavailable);
    // With no key wrap to ask, it isn't guessed lost.
    assert_eq!(secret_of(None)[0].1, PgpSecretState::Present);
}

#[test]
fn removing_unusable_keys_leaves_them_imported_and_generate_works_again() {
    let (_dir, path) = database();
    let id = account(&path);
    let kw = MemoryKeyWrap::new();
    let alice = expected_fingerprint("alice");
    import_keys(Some(&kw), &path, id, &fixture("alice.sec.asc"), None).unwrap();
    assert_eq!(unusable_secret_key_count(Some(&kw), &path), Ok(0));
    kw.remove_key(WrapPolicy::Plain);
    assert_eq!(unusable_secret_key_count(Some(&kw), &path), Ok(1));
    assert_eq!(remove_unusable_secret_keys(Some(&kw), &path), Ok(1));
    assert_eq!(unusable_secret_key_count(Some(&kw), &path), Ok(0));
    let listed = list_keys(Some(&kw), &path).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].source, PgpKeySource::Imported);
    assert_eq!(listed[0].secret, PgpSecretState::None);
    assert_eq!(listed[0].protection, None);
    assert_eq!(listed[0].account_id, Some(id));
    assert_eq!(listed[0].fingerprint, alice);
    assert!(listed[0].readable);
    generate_key(Some(&kw), &path, id, "ann@example.org", "Ann").unwrap();
    assert_eq!(list_keys(Some(&kw), &path).unwrap().len(), 2);
    import_keys(Some(&kw), &path, id, &fixture("alice.sec.asc"), None).unwrap();
    // Before the app installs its key wrap, neither says "none".
    assert_eq!(
        unusable_secret_key_count(None, &path),
        Err(PgpFailure::KeyWrapNotInstalled)
    );
    assert_eq!(
        remove_unusable_secret_keys(None, &path),
        Err(PgpFailure::KeyWrapNotInstalled)
    );
}

#[test]
fn removing_with_no_key_wrap_installed_clears_nothing_not_even_a_damaged_row() {
    let (_dir, path) = database();
    let id = account(&path);
    let kw = MemoryKeyWrap::new();
    let damaged = generate_key(Some(&kw), &path, id, "ann@example.org", "Ann").unwrap();
    generate_key(Some(&kw), &path, id, "ann@example.org", "Ann").unwrap();
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute_batch("PRAGMA ignore_check_constraints = ON")
        .unwrap();
    raw.execute(
        "UPDATE pgp_keys SET wrap_policy = 5 WHERE fingerprint = ?1",
        [&damaged],
    )
    .unwrap();
    drop(raw);
    assert_eq!(
        remove_unusable_secret_keys(None, &path),
        Err(PgpFailure::KeyWrapNotInstalled)
    );
    // The call failed, so nothing changed (AGENTS.md section 3).
    let store = Store::open(&path).unwrap();
    let row = store.pgp_key(&damaged).unwrap().unwrap();
    assert!(row.wrapped.is_some());
}

#[test]
fn the_screen_lock_switch_asks_for_the_unlock_then_succeeds() {
    let (_dir, path) = database();
    let id = account(&path);
    let kw = NeedsUnlock::default();
    generate_key(Some(&kw), &path, id, "ann@example.org", "Ann").unwrap();
    assert_eq!(pgp_get_screen_lock(path.clone(), id), Ok(false));
    assert_eq!(
        set_screen_lock(Some(&kw), &path, id, true),
        Err(PgpFailure::AuthenticationRequired)
    );
    assert_eq!(pgp_get_screen_lock(path.clone(), id), Ok(false));
    *kw.unlocked.lock().unwrap() = true;
    assert_eq!(set_screen_lock(Some(&kw), &path, id, true), Ok(()));
    assert_eq!(pgp_get_screen_lock(path.clone(), id), Ok(true));
    let listed = list_keys(Some(&kw), &path).unwrap();
    assert_eq!(listed[0].protection, Some(PgpProtection::ScreenLock));
    assert_eq!(
        pgp_get_screen_lock(path.clone(), id + 1),
        Err(PgpFailure::NotFound)
    );
    assert_eq!(
        set_screen_lock(Some(&kw), &path, id + 1, true),
        Err(PgpFailure::NotFound)
    );
}

/// The tag and the byte range of each OpenPGP packet in `bytes` (RFC 9580 §4.2, old and new
/// headers, no partial lengths: the fixture has none).
fn packets(bytes: &[u8]) -> Vec<(u8, std::ops::Range<usize>)> {
    let byte = |i: usize| usize::from(bytes[i]);
    let four = |i: usize| {
        usize::try_from(u32::from_be_bytes([
            bytes[i],
            bytes[i + 1],
            bytes[i + 2],
            bytes[i + 3],
        ]))
        .unwrap()
    };
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let first = bytes[at];
        let (tag, header, len) = if first & 0x40 == 0 {
            let tag = (first >> 2) & 0x0F;
            match first & 3 {
                0 => (tag, 2, byte(at + 1)),
                1 => (tag, 3, (byte(at + 1) << 8) + byte(at + 2)),
                2 => (tag, 5, four(at + 1)),
                _ => panic!("indeterminate length"),
            }
        } else {
            let tag = first & 0x3F;
            match bytes[at + 1] {
                0..=191 => (tag, 2, byte(at + 1)),
                192..=223 => (tag, 3, ((byte(at + 1) - 192) << 8) + byte(at + 2) + 192),
                255 => (tag, 6, four(at + 2)),
                _ => panic!("partial length"),
            }
        };
        out.push((tag, at..at + header + len));
        at += header + len;
    }
    out
}

/// alice's public key with a user id on a real domain after its primary key, carrying a copy of
/// her own user id's certification: valid for another user id, so the new one never counts in the
/// key's info, but it is in the bytes all the same (rPGP drops a user id with no signature at all).
fn with_real_domain_user_id() -> Vec<u8> {
    let key = fixture("alice.pub.gpg");
    let parts = packets(&key);
    assert_eq!(parts[0].0, 6, "a primary public key first");
    let uid_at = parts.iter().position(|(tag, _)| *tag == 13).unwrap();
    let (tag, sig) = parts[uid_at + 1].clone();
    assert_eq!(tag, 2, "a signature after the user id");
    let uid = b"Someone <someone@gmail.com>";
    let end = parts[0].1.end;
    let mut out = key[..end].to_vec();
    out.push(0xCD);
    out.push(u8::try_from(uid.len()).unwrap());
    out.extend_from_slice(uid);
    out.extend_from_slice(&key[sig]);
    out.extend_from_slice(&key[end..]);
    out
}

#[cfg(debug_assertions)]
#[test]
fn a_debug_build_refuses_a_real_domain_key() {
    let (_dir, path) = database();
    let id = account(&path);
    let kw = MemoryKeyWrap::new();
    assert_eq!(
        import_keys(Some(&kw), &path, id, &with_real_domain_user_id(), None),
        Err(PgpFailure::NotATestKey)
    );
    assert!(pgp_list_keys(path).unwrap().is_empty());
}

#[cfg(not(debug_assertions))]
#[test]
fn a_release_build_takes_a_real_domain_key() {
    let (_dir, path) = database();
    let id = account(&path);
    let kw = MemoryKeyWrap::new();
    assert_eq!(
        import_keys(Some(&kw), &path, id, &with_real_domain_user_id(), None).map(|k| k.len()),
        Ok(1)
    );
}

#[test]
fn a_key_too_costly_to_unlock_is_refused_as_such_and_not_stored() {
    // The fuzz seed: alice's key behind an Argon2 S2K asking for 2^40 KiB, far past the 256 MiB cap
    // (#2116). Refused before any derivation, with its own code, whatever the passphrase.
    let (_dir, path) = database();
    let id = account(&path);
    let kw = MemoryKeyWrap::new();
    let costly = fixture("alice-argon2-costly.sec.asc");
    assert_eq!(
        import_keys(Some(&kw), &path, id, &costly, Some(b"any passphrase")),
        Err(PgpFailure::TooCostly)
    );
    assert!(list_keys(Some(&kw), &path).unwrap().is_empty());
}

#[test]
fn every_core_error_maps_to_its_own_code() {
    let cases: Vec<(PgpError, PgpFailure)> = vec![
        (KeyError::TooLarge { max: 1 }.into(), PgpFailure::TooLarge),
        (
            KeyError::TooManyKeys { max: 1 }.into(),
            PgpFailure::TooManyKeys,
        ),
        (KeyError::NoKeys.into(), PgpFailure::NoKeys),
        (KeyError::Malformed.into(), PgpFailure::Malformed),
        (
            KeyError::PassphraseRequired.into(),
            PgpFailure::PassphraseRequired,
        ),
        (
            KeyError::WrongPassphrase.into(),
            PgpFailure::WrongPassphrase,
        ),
        (
            KeyError::PassphraseEmpty.into(),
            PgpFailure::PassphraseEmpty,
        ),
        (
            KeyError::PassphraseTooShort.into(),
            PgpFailure::PassphraseTooShort,
        ),
        (
            KeyError::PassphraseTooLong.into(),
            PgpFailure::PassphraseTooLong,
        ),
        (KeyError::NoSecret.into(), PgpFailure::NoSecret),
        (KeyError::StubbedSecret.into(), PgpFailure::StubbedSecret),
        (
            KeyError::Unsupported { what: "x" }.into(),
            PgpFailure::Unsupported,
        ),
        (KeyError::TooCostly.into(), PgpFailure::TooCostly),
        (
            KeyError::TooCostlyTogether.into(),
            PgpFailure::TooCostlyTogether,
        ),
        (KeyError::DifferentKey.into(), PgpFailure::Internal),
        (KeyError::BadUserId.into(), PgpFailure::BadUserId),
        (KeyError::Generate.into(), PgpFailure::Internal),
        (KeyError::Operation.into(), PgpFailure::Internal),
        (
            mailcrane_store::StoreError::Invalid { field: "x" }.into(),
            PgpFailure::Storage,
        ),
        (PgpError::KeysUnavailable, PgpFailure::KeysUnavailable),
        (
            PgpError::AuthenticationRequired,
            PgpFailure::AuthenticationRequired,
        ),
        (PgpError::SecretDamaged, PgpFailure::SecretDamaged),
        (PgpError::Platform, PgpFailure::Platform),
        (PgpError::NotFound, PgpFailure::NotFound),
        (PgpError::UnknownAddress, PgpFailure::UnknownAddress),
        (PgpError::NotATestKey, PgpFailure::NotATestKey),
    ];
    for (error, want) in &cases {
        assert_eq!(PgpFailure::from(error), *want, "{error:?}");
    }
}

#[test]
fn records_round_trip_every_field() {
    let info = KeyInfo {
        fingerprint: "A".repeat(40),
        key_id: "B".repeat(16),
        version: 4,
        user_ids: vec![
            b"Ann <Ann@Example.org>".to_vec(),
            b"ann@example.org".to_vec(),
            b"no address".to_vec(),
        ],
        primary_user_id: Some(1),
        created_at: 10,
        expires_at: Some(20),
        revoked: true,
        can_encrypt: true,
        can_sign: false,
        decryption_ids: Vec::new(),
    };
    let preview = PgpKeyPreview::from(&info);
    assert_eq!(
        preview,
        PgpKeyPreview {
            fingerprint: "A".repeat(40),
            key_id: "B".repeat(16),
            version: 4,
            user_ids: vec![
                "Ann <Ann@Example.org>".into(),
                "ann@example.org".into(),
                "no address".into()
            ],
            created_at: 10,
            expires_at: Some(20),
            revoked: true,
            can_encrypt: true,
            can_sign: false,
            secret: PgpSecretKind::None,
        }
    );
    let stored = StoredKey {
        info,
        has_secret: true,
        policy: Some(WrapPolicy::ScreenLock),
        readable: true,
        account: Some(AccountId(7)),
        added_at: 30,
    };
    assert_eq!(
        entry(&stored, PgpSecretState::Unavailable),
        PgpKeyEntry {
            fingerprint: "A".repeat(40),
            key_id: "B".repeat(16),
            version: 4,
            user_ids: preview.user_ids.clone(),
            primary_user_id: Some("ann@example.org".into()),
            addresses: vec!["ann@example.org".into()],
            created_at: 10,
            expires_at: Some(20),
            added_at: 30,
            revoked: true,
            can_encrypt: true,
            can_sign: false,
            readable: true,
            source: PgpKeySource::Mine,
            secret: PgpSecretState::Unavailable,
            protection: Some(PgpProtection::ScreenLock),
            account_id: Some(7),
        }
    );
    for (s, k) in [
        (SecretState::None, PgpSecretKind::None),
        (SecretState::Unlocked, PgpSecretKind::Unlocked),
        (SecretState::Locked, PgpSecretKind::Locked),
        (SecretState::Stubbed, PgpSecretKind::Stubbed),
    ] {
        assert_eq!(PgpSecretKind::from(s), k);
    }
    assert_eq!(PgpProtection::from(WrapPolicy::Plain), PgpProtection::Plain);
    assert_eq!(
        ImportedKey {
            fingerprint: "C".repeat(40),
            has_secret: false
        }
        .clone(),
        ImportedKey {
            fingerprint: "C".repeat(40),
            has_secret: false
        }
    );
}

/// Every event and span field, at every level, from any target.
#[derive(Default, Clone)]
struct Everything(std::sync::Arc<Mutex<String>>);

impl Visit for Everything {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let mut out = self.0.lock().unwrap();
        out.push_str(&format!(" {}={:?}", field.name(), value));
    }
}

impl Subscriber for Everything {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, attrs: &Attributes<'_>) -> Id {
        attrs.record(&mut self.clone());
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, values: &Record<'_>) {
        values.record(&mut self.clone());
    }
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        event.record(&mut self.clone());
        self.0.lock().unwrap().push('\n');
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

#[test]
fn no_passphrase_user_id_or_fingerprint_reaches_a_log_or_a_debug() {
    const MARKER: &[u8] = b"PASSPHRASE-MARKER";
    let (_dir, path) = database();
    let id = account(&path);
    let kw = MemoryKeyWrap::new();
    let alice = expected_fingerprint("alice");
    let bob_key = fixture("bob-rsa.sec-protected.asc");
    let log = Everything::default();
    let (failed, exported, entries) = tracing::subscriber::with_default(log.clone(), || {
        let failed = import_keys(Some(&kw), &path, id, &bob_key, Some(MARKER));
        import_keys(Some(&kw), &path, id, &fixture("alice.sec.asc"), None).unwrap();
        let exported = export_secret_key(Some(&kw), &path, &alice, MARKER);
        let refused = export_secret_key(Some(&kw), &path, &alice, b"short");
        assert_eq!(refused, Err(PgpFailure::PassphraseTooShort));
        let entries = list_keys(Some(&kw), &path).unwrap();
        (failed, exported, entries)
    });
    assert_eq!(failed, Err(PgpFailure::WrongPassphrase));
    let exported = exported.unwrap();
    let marker = std::str::from_utf8(MARKER).unwrap();
    let logged = log.0.lock().unwrap().clone();
    assert!(
        logged.contains("pgp_import_keys"),
        "the failure is logged: {logged}"
    );
    for needle in [marker, alice.as_str(), "example.org", "Alice"] {
        assert!(!logged.contains(needle), "{needle} in the log: {logged}");
    }
    // The locked export holds no passphrase in clear.
    assert!(!exported.windows(MARKER.len()).any(|w| w == MARKER));
    let previews = pgp_preview_keys(fixture("alice.sec.asc")).unwrap();
    let printed = format!(
        "{entries:?} {previews:?} {failed:?} {:?}",
        PgpFailure::WrongPassphrase
    );
    for needle in [marker, "example.org", "Alice"] {
        assert!(!printed.contains(needle), "{needle} in a Debug: {printed}");
    }
}

#[test]
fn no_new_function_is_instrumented() {
    let source = include_str!("pgp_keys.rs");
    assert!(!source.contains(concat!("tracing::", "instrument")));
    assert!(!source.contains(concat!("#[", "instrument")));
}

#[test]
fn a_peer_key_round_trips_every_field_and_debug_hides_who() {
    use mailcrane_store::AutocryptPeerKey;
    let entry = AutocryptPeerKey {
        addr: "bob@example.org".into(),
        source: PeerKeySource::Autocrypt,
        key: vec![1, 2, 3],
        key_timestamp: 40,
        last_seen: Some(50),
        prefer_encrypt: true,
        key_changed_at: Some(45),
        previous_fingerprint: Some("D".repeat(40)),
    };
    let info = KeyInfo {
        fingerprint: "A".repeat(40),
        key_id: "B".repeat(16),
        version: 4,
        user_ids: vec![b"Bob <bob@example.org>".to_vec()],
        primary_user_id: Some(0),
        created_at: 10,
        expires_at: Some(20),
        revoked: true,
        can_encrypt: true,
        can_sign: true,
        decryption_ids: Vec::new(),
    };
    let readable = PgpPeerKey::from(&PeerKey {
        entry: entry.clone(),
        info: Some(info),
    });
    assert_eq!(
        readable,
        PgpPeerKey {
            addr: "bob@example.org".into(),
            source: PgpKeySource::Autocrypt,
            fingerprint: "A".repeat(40),
            key_id: "B".repeat(16),
            user_ids: vec!["Bob <bob@example.org>".into()],
            created_at: 10,
            expires_at: Some(20),
            revoked: true,
            can_encrypt: true,
            readable: true,
            key_timestamp: 40,
            last_seen: Some(50),
            prefer_encrypt: true,
            key_changed_at: Some(45),
            previous_fingerprint: Some("D".repeat(40)),
        }
    );
    let unreadable = PgpPeerKey::from(&PeerKey {
        entry: AutocryptPeerKey {
            source: PeerKeySource::Gossip,
            last_seen: None,
            prefer_encrypt: false,
            key_changed_at: None,
            previous_fingerprint: None,
            ..entry
        },
        info: None,
    });
    assert_eq!(
        unreadable,
        PgpPeerKey {
            addr: "bob@example.org".into(),
            source: PgpKeySource::Gossip,
            fingerprint: String::new(),
            key_id: String::new(),
            user_ids: Vec::new(),
            created_at: 0,
            expires_at: None,
            revoked: false,
            can_encrypt: false,
            readable: false,
            key_timestamp: 40,
            last_seen: None,
            prefer_encrypt: false,
            key_changed_at: None,
            previous_fingerprint: None,
        }
    );
    let printed = format!("{readable:?} {unreadable:?}");
    for needle in ["example.org", "Bob", "AAAA", "DDDD", "BBBB"] {
        assert!(!printed.contains(needle), "{needle} in a Debug: {printed}");
    }
}

#[test]
fn peer_keys_list_and_a_change_is_acknowledged() {
    let (_dir, path) = database();
    let id = account(&path);
    let store = Store::open(&path).unwrap();
    let a = AccountId(id);
    let alice = fixture("alice.pub.gpg");
    let alice_fp = expected_fingerprint("alice");
    store
        .update_autocrypt_peer(
            a,
            "alice@example.org",
            100,
            Some(mailcrane_store::AutocryptSeen {
                key: &alice,
                prefer_encrypt: true,
            }),
        )
        .unwrap();
    store
        .record_peer_key_change(
            a,
            "alice@example.org",
            &alice,
            &"E".repeat(40),
            &alice_fp,
            100,
        )
        .unwrap();
    store
        .update_autocrypt_gossip(a, "zed@example.org", 90, b"not a key")
        .unwrap();

    let log = Everything::default();
    let listed = tracing::subscriber::with_default(log.clone(), || {
        pgp_list_peer_keys(path.clone(), id, None, false, 0).unwrap()
    });
    assert_eq!(listed.len(), 1, "0 counts as 1");
    let all = pgp_list_peer_keys(path.clone(), id, None, false, 50).unwrap();
    assert_eq!(all.len(), 2);
    let first = &all[0];
    assert_eq!(first.addr, "alice@example.org");
    assert_eq!(first.source, PgpKeySource::Autocrypt);
    assert_eq!(first.fingerprint, alice_fp);
    assert!(first.readable && first.prefer_encrypt);
    assert_eq!(first.key_changed_at, Some(100));
    assert_eq!(first.previous_fingerprint, Some("E".repeat(40)));
    let zed = &all[1];
    assert_eq!((zed.source, zed.readable), (PgpKeySource::Gossip, false));
    let rest = pgp_list_peer_keys(path.clone(), id, Some(first.addr.clone()), false, 50).unwrap();
    assert_eq!(rest, all[1..], "the page after alice's own key");
    assert!(
        pgp_list_peer_keys(path.clone(), id, Some(zed.addr.clone()), true, 50)
            .unwrap()
            .is_empty()
    );

    assert_eq!(
        pgp_acknowledge_peer_key_change(
            path.clone(),
            id,
            "alice@example.org".into(),
            "E".repeat(40),
            100
        ),
        Ok(false),
        "not the key the user was shown"
    );
    assert_eq!(
        pgp_acknowledge_peer_key_change(
            path.clone(),
            id,
            "alice@example.org".into(),
            alice_fp.clone(),
            99
        ),
        Ok(false),
        "not the change the user was shown"
    );
    assert_eq!(
        pgp_acknowledge_peer_key_change(
            path.clone(),
            id,
            "Alice@Example.org".into(),
            alice_fp.clone(),
            100
        ),
        Ok(true)
    );
    assert_eq!(
        pgp_acknowledge_peer_key_change(
            path.clone(),
            id,
            "alice@example.org".into(),
            alice_fp.clone(),
            100
        ),
        Ok(false)
    );
    let again = pgp_list_peer_keys(path.clone(), id, None, false, 1).unwrap();
    assert_eq!(
        (
            again[0].key_changed_at,
            again[0].previous_fingerprint.clone()
        ),
        (None, None)
    );

    let failures = tracing::subscriber::with_default(log.clone(), || {
        (
            pgp_list_peer_keys(path.clone(), id + 1000, None, false, 10),
            pgp_acknowledge_peer_key_change(
                path.clone(),
                id + 1000,
                "alice@example.org".into(),
                alice_fp.clone(),
                100,
            ),
        )
    });
    assert_eq!(
        failures,
        (Err(PgpFailure::NotFound), Err(PgpFailure::NotFound))
    );
    let logged = log.0.lock().unwrap().clone();
    assert!(logged.contains("pgp_list_peer_keys"), "{logged}");
    for needle in [alice_fp.as_str(), "example.org", "Alice"] {
        assert!(!logged.contains(needle), "{needle} in the log: {logged}");
    }
}
