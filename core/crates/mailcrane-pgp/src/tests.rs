//! Tests against GnuPG-made fixtures (`tests/fixtures/pgp/`, see its README)
//! and keys made here. Every identity is on example.org.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The fingerprint GnuPG printed for a fixture key (`fingerprints.txt`).
fn gpg_fingerprint(who: &str) -> String {
    String::from_utf8(fixture("fingerprints.txt"))
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{who} ")).map(str::to_owned))
        .unwrap()
}

fn only(input: &[u8]) -> ParsedKey {
    let mut keys = parse_keys(input).unwrap();
    assert_eq!(keys.len(), 1);
    keys.remove(0)
}

const BOB_PASSPHRASE: &[u8] = b"correct horse example";

#[test]
fn every_fixture_has_gnupgs_fingerprint() {
    for (file, who) in [
        ("alice.pub.asc", "alice"),
        ("alice.pub.gpg", "alice"),
        ("alice.sec.asc", "alice"),
        ("bob-rsa.pub.asc", "bob"),
        ("bob-rsa.sec-protected.asc", "bob"),
        ("carol-sign-only.pub.asc", "carol"),
        ("dave-expired.pub.asc", "dave"),
        ("erin-revoked.pub.asc", "erin"),
        ("zoe-unicode.pub.asc", "zoe"),
    ] {
        let key = only(&fixture(file));
        assert_eq!(key.info().fingerprint, gpg_fingerprint(who), "{file}");
        assert_eq!(key.info().version, 4, "{file}");
        assert_eq!(&key.info().fingerprint[24..], key.info().key_id, "{file}");
    }
}

#[test]
fn an_ed25519_key_with_a_cv25519_subkey_signs_and_encrypts() {
    let key = only(&fixture("alice.pub.asc"));
    let info = key.info();
    assert_eq!(
        info.user_ids,
        vec![b"Alice Example <alice@example.org>".to_vec()]
    );
    assert!(info.can_sign && info.can_encrypt);
    assert!(!info.revoked);
    assert_eq!(info.expires_at, None);
    assert_eq!(key.secret_state(), SecretState::None);
}

#[test]
fn binary_and_armored_input_give_the_same_key() {
    let armored = only(&fixture("alice.pub.asc"));
    let binary = only(&fixture("alice.pub.gpg"));
    assert_eq!(armored.info(), binary.info());
    assert_eq!(
        armored.public_key_bytes().unwrap(),
        binary.public_key_bytes().unwrap()
    );
}

#[test]
fn a_key_without_an_encryption_subkey_imports_with_can_encrypt_false() {
    let info = only(&fixture("carol-sign-only.pub.asc")).info().clone();
    assert!(info.can_sign);
    assert!(!info.can_encrypt);
}

#[test]
fn an_expired_key_imports_with_its_expiry() {
    let info = only(&fixture("dave-expired.pub.asc")).info().clone();
    assert_eq!(info.created_at, 1_577_836_800); // 2020-01-01T00:00:00Z
    assert_eq!(info.expires_at, Some(1_577_836_800 + 86_400));
}

#[test]
fn a_revoked_key_imports_marked_revoked() {
    let info = only(&fixture("erin-revoked.pub.asc")).info().clone();
    assert!(info.revoked);
}

#[test]
fn unicode_and_long_user_ids_come_back_byte_exact() {
    let info = only(&fixture("zoe-unicode.pub.asc")).info().clone();
    let long = format!("{} Example <long@example.org>", "Long".repeat(150));
    assert_eq!(
        info.user_ids,
        vec![
            "Zoë Exämple ✉ <zoe@example.org>".as_bytes().to_vec(),
            long.into_bytes()
        ]
    );
}

#[test]
fn a_keyring_of_two_gives_both_keys() {
    let keys = parse_keys(&fixture("keyring-two.pub.asc")).unwrap();
    let fprs: Vec<_> = keys.iter().map(|k| k.info().fingerprint.clone()).collect();
    assert_eq!(
        fprs,
        vec![gpg_fingerprint("alice"), gpg_fingerprint("carol")]
    );
}

#[test]
fn an_unprotected_secret_key_unlocks_without_a_passphrase() {
    let key = only(&fixture("alice.sec.asc"));
    assert_eq!(key.secret_state(), SecretState::Unlocked);
    let material = unlock(key, None).unwrap();
    assert_eq!(material.info().fingerprint, gpg_fingerprint("alice"));
}

#[test]
fn a_protected_secret_key_needs_the_right_passphrase() {
    let key = || only(&fixture("bob-rsa.sec-protected.asc"));
    assert_eq!(key().secret_state(), SecretState::Locked);
    assert_eq!(
        unlock(key(), None).unwrap_err(),
        KeyError::PassphraseRequired
    );
    assert_eq!(
        unlock(key(), Some(b"wrong horse example")).unwrap_err(),
        KeyError::WrongPassphrase
    );
    let material = unlock(key(), Some(BOB_PASSPHRASE)).unwrap();
    // Unlocked for good: it parses back with no passphrase protection.
    let again = SecretKeyMaterial::from_unwrapped(Zeroizing::new(material.expose().to_vec()));
    assert_eq!(again.unwrap().info().fingerprint, gpg_fingerprint("bob"));
}

#[test]
fn a_gnupg_stubbed_secret_key_is_refused_for_its_secret_part() {
    let key = only(&fixture("alice.sec-subkeys-only.asc"));
    assert_eq!(key.secret_state(), SecretState::Stubbed);
    // The public part is still there to import.
    assert_eq!(key.info().fingerprint, gpg_fingerprint("alice"));
    assert!(key.public_key_bytes().is_ok());
    assert_eq!(unlock(key, None).unwrap_err(), KeyError::StubbedSecret);
}

#[test]
fn a_public_key_has_no_secret_to_unlock() {
    let key = only(&fixture("alice.pub.asc"));
    assert_eq!(unlock(key, None).unwrap_err(), KeyError::NoSecret);
}

#[test]
fn a_generated_key_is_v4_ed25519_with_an_encryption_subkey() {
    let material = generate("Test Example <test@example.org>").unwrap();
    let info = material.info();
    assert_eq!(info.version, 4);
    assert_eq!(
        info.user_ids,
        vec![b"Test Example <test@example.org>".to_vec()]
    );
    assert!(info.can_sign && info.can_encrypt);
    assert!(!info.revoked);
    assert_eq!(info.expires_at, None);
    let public = material.public_key_bytes().unwrap();
    assert_eq!(public_key_info(&public).unwrap(), *info);
}

#[test]
fn a_generated_key_signs_and_its_public_key_verifies() {
    let material = generate("Test Example <test@example.org>").unwrap();
    let sig = material.sign_detached(b"a short test text").unwrap();
    let public = material.public_key_bytes().unwrap();
    verify_detached(&public, b"a short test text", &sig).unwrap();
    assert!(verify_detached(&public, b"another text", &sig).is_err());
}

#[test]
fn an_exported_public_key_reimports_with_the_same_fingerprint() {
    let material = generate("Test Example <test@example.org>").unwrap();
    let armored = public_armored(&material.public_key_bytes().unwrap()).unwrap();
    assert!(armored.starts_with("-----BEGIN PGP PUBLIC KEY BLOCK-----"));
    assert!(!armored.contains("PRIVATE"));
    let key = only(armored.as_bytes());
    assert_eq!(key.info().fingerprint, material.info().fingerprint);
    assert_eq!(key.secret_state(), SecretState::None);
}

#[test]
fn bad_user_ids_are_refused_for_new_keys() {
    for bad in [
        "",
        "Nul\0 Example <n@example.org>",
        "Line\nbreak <l@example.org>",
    ] {
        assert_eq!(generate(bad).unwrap_err(), KeyError::BadUserId, "{bad:?}");
    }
    let long = "a".repeat(MAX_USER_ID_BYTES + 1);
    assert_eq!(generate(&long).unwrap_err(), KeyError::BadUserId);
}

#[test]
fn debug_output_never_shows_secrets_or_user_ids() {
    let material = generate("Secretive Example <secretive@example.org>").unwrap();
    let printed = format!("{material:?} {:?}", material.info());
    assert!(printed.contains(&material.info().fingerprint));
    assert!(!printed.contains("Secretive"));
    assert!(!printed.contains("example.org"));
    let parsed = only(&fixture("alice.sec.asc"));
    let printed = format!("{parsed:?}");
    assert!(!printed.contains("Alice") && !printed.contains("PRIVATE"));
}

// --- Limits and malformed input ---

#[test]
fn input_above_the_cap_is_refused_before_parsing() {
    let big = vec![b'a'; MAX_INPUT_BYTES + 1];
    assert_eq!(
        parse_keys(&big).unwrap_err(),
        KeyError::TooLarge {
            max: MAX_INPUT_BYTES
        }
    );
}

#[test]
fn more_than_the_key_cap_is_refused() {
    let one = fixture("alice.pub.gpg");
    let many: Vec<u8> = std::iter::repeat_n(one.as_slice(), MAX_KEYS + 1)
        .flatten()
        .copied()
        .collect();
    assert_eq!(
        parse_keys(&many).unwrap_err(),
        KeyError::TooManyKeys { max: MAX_KEYS }
    );
}

#[test]
fn empty_and_non_key_input_is_an_error_not_a_panic() {
    assert!(parse_keys(b"").is_err());
    assert!(parse_keys(b"hello").is_err());
    let message = b"-----BEGIN PGP MESSAGE-----\n\nhQEMA1234\n-----END PGP MESSAGE-----\n";
    assert!(parse_keys(message).is_err());
}

#[test]
fn armor_with_crlf_line_endings_parses() {
    let text = String::from_utf8(fixture("alice.pub.asc")).unwrap();
    let crlf = text.replace('\n', "\r\n");
    assert_eq!(
        only(crlf.as_bytes()).info().fingerprint,
        gpg_fingerprint("alice")
    );
}

#[test]
fn armor_without_its_checksum_parses() {
    let text = String::from_utf8(fixture("alice.pub.asc")).unwrap();
    let no_crc: String = text
        .lines()
        .filter(|l| !(l.starts_with('=') && l.len() == 5))
        .map(|l| format!("{l}\n"))
        .collect();
    assert_ne!(no_crc, text);
    assert_eq!(
        only(no_crc.as_bytes()).info().fingerprint,
        gpg_fingerprint("alice")
    );
}

#[test]
fn text_before_the_armor_and_junk_after_it_are_ignored() {
    let mut input = b"Here's my key, from an email:\r\n\r\n".to_vec();
    input.extend(fixture("alice.pub.asc"));
    input.extend(b"\n-- \nsent from my phone\n");
    assert_eq!(only(&input).info().fingerprint, gpg_fingerprint("alice"));
}

#[test]
fn truncated_keys_fail_cleanly() {
    let binary = fixture("alice.pub.gpg");
    for len in [1, 2, 10, binary.len() / 2, binary.len() - 1] {
        let _ = parse_keys(&binary[..len]);
    }
    let armored = fixture("alice.sec.asc");
    for len in [20, armored.len() / 2] {
        let _ = parse_keys(&armored[..len]);
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(256))]

    /// Arbitrary bytes never panic.
    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..4096)) {
        let _ = parse_keys(&bytes);
    }

    /// Fixture keys with bytes flipped never panic, and whatever still
    /// parses can be unlocked or refused without panicking either.
    #[test]
    fn mutated_fixture_keys_never_panic(
        which in 0usize..4,
        flips in proptest::collection::vec((proptest::prelude::any::<usize>(), proptest::prelude::any::<u8>()), 1..8),
    ) {
        let name = ["alice.pub.gpg", "alice.sec.asc", "bob-rsa.sec-protected.asc", "keyring-two.pub.asc"][which];
        let mut bytes = fixture(name);
        for (at, xor) in flips {
            let at = at % bytes.len();
            bytes[at] ^= xor;
        }
        if let Ok(keys) = parse_keys(&bytes) {
            for key in keys {
                let _ = key.public_key_bytes();
                let _ = unlock(key, Some(BOB_PASSPHRASE));
            }
        }
    }
}
