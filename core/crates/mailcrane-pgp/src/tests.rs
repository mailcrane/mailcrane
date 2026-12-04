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

fn public_fixture(name: &str) -> SignedPublicKey {
    let (key, _) = SignedPublicKey::from_armor_single(Cursor::new(fixture(name))).unwrap();
    key
}

#[test]
fn an_expired_encryption_subkey_does_not_count() {
    // #824 review: Frank's key never expires, but its only encryption
    // subkey expired a day after it was made in 2020.
    let key = public_fixture("frank-expired-subkey.pub.asc");
    let now = KeyInfo::from_public(&key).unwrap();
    assert_eq!(now.expires_at, None);
    assert!(!now.can_encrypt, "an expired subkey can't be encrypted to");
    // While it was valid (2020-01-01 12:00 UTC), it could.
    assert!(
        KeyInfo::from_public_at(&key, 1_577_880_000)
            .unwrap()
            .can_encrypt
    );
}

#[test]
fn a_key_with_no_valid_self_signature_is_unusable() {
    // #824 review: with no self-signature the key says nothing about its
    // use, so it can't sign or encrypt (not "anything its algorithm can").
    let mut key = public_fixture("alice.pub.asc");
    assert!(KeyInfo::from_public(&key).unwrap().can_encrypt);
    for user in &mut key.details.users {
        user.signatures.clear();
    }
    key.details.direct_signatures.clear();
    let info = KeyInfo::from_public(&key).unwrap();
    assert!(!info.can_sign && !info.can_encrypt);
    assert!(info.user_ids.is_empty());
    // The compose rule agrees (#527 round 1): it neither signs nor is encrypted to.
    let now = 1_800_000_000;
    assert!(!can_sign_with(&binary(&key), now));
    assert!(!can_encrypt_to(&binary(&key), now));
}

#[test]
fn a_v6_keys_flags_come_from_its_direct_key_signature() {
    // #824 review: rPGP's v6 keys carry key flags only in the direct-key
    // signature; their user id certifications have none.
    let mut params = SecretKeyParamsBuilder::default();
    params
        .version(pgp::types::KeyVersion::V6)
        .key_type(KeyType::Ed25519)
        .can_certify(true)
        .can_sign(false)
        .can_encrypt(EncryptionCaps::None)
        .primary_user_id("Vera Example <vera@example.org>".to_owned());
    let key = params.build().unwrap().generate(rand::rngs::OsRng).unwrap();
    let public = key.to_public_key();
    assert!(!public.details.direct_signatures.is_empty());
    let info = KeyInfo::from_public(&public).unwrap();
    assert_eq!(info.version, 6);
    assert!(
        !info.can_sign,
        "the direct-key signature grants certification only"
    );
}

#[test]
fn an_armored_key_parses_after_a_bom_or_a_non_ascii_preamble() {
    // #824 review: both used to take rPGP's binary path and fail.
    let armored = fixture("alice.pub.asc");
    let mut with_bom = b"\xEF\xBB\xBF".to_vec();
    with_bom.extend_from_slice(&armored);
    assert_eq!(only(&with_bom).info().fingerprint, gpg_fingerprint("alice"));
    for preamble in ["Мой ключ:\n", "Él dice: aquí está\r\n\r\n"] {
        let mut input = preamble.as_bytes().to_vec();
        input.extend_from_slice(&armored);
        assert_eq!(
            only(&input).info().fingerprint,
            gpg_fingerprint("alice"),
            "{preamble:?}"
        );
    }
    // The binary form still parses as binary.
    assert_eq!(
        only(&fixture("alice.pub.gpg")).info().fingerprint,
        gpg_fingerprint("alice")
    );
}

fn binary(key: &SignedPublicKey) -> Vec<u8> {
    key.to_bytes().unwrap()
}

#[test]
fn a_stripped_copy_never_erases_a_stored_revocation() {
    // #824 review: revocations can be removed without any key, so a refresh
    // must merge, never replace.
    let revoked = public_fixture("erin-revoked.pub.asc");
    let mut stripped = revoked.clone();
    stripped.details.revocation_signatures.clear();
    assert!(public_key_info(&binary(&revoked)).unwrap().revoked);
    assert!(!public_key_info(&binary(&stripped)).unwrap().revoked);
    for (stored, incoming) in [(&revoked, &stripped), (&stripped, &revoked)] {
        let merged = merge_public(&binary(stored), &binary(incoming)).unwrap();
        assert!(public_key_info(&merged).unwrap().revoked);
    }
}

#[test]
fn merging_keeps_every_subkey_and_user_id_once() {
    let full = public_fixture("alice.pub.asc");
    let mut no_subkeys = full.clone();
    no_subkeys.public_subkeys.clear();
    let merged = merge_public(&binary(&no_subkeys), &binary(&full)).unwrap();
    let back = SignedPublicKey::from_bytes(Cursor::new(&merged)).unwrap();
    assert_eq!(back.public_subkeys.len(), full.public_subkeys.len());
    assert_eq!(back.details.users.len(), full.details.users.len());
    // Merging a copy into itself changes nothing.
    assert_eq!(
        merge_public(&binary(&full), &binary(&full)).unwrap(),
        binary(&full)
    );
}

#[test]
fn merging_two_different_keys_is_refused() {
    let alice = binary(&public_fixture("alice.pub.asc"));
    let carol = binary(&public_fixture("carol-sign-only.pub.asc"));
    assert!(matches!(
        merge_public(&alice, &carol),
        Err(KeyError::DifferentKey)
    ));
}

#[test]
fn the_primary_user_id_is_named() {
    let info = KeyInfo::from_public(&public_fixture("alice.pub.asc")).unwrap();
    assert_eq!(info.primary_user_id, Some(0));
    assert_eq!(info.user_ids[0], b"Alice Example <alice@example.org>");
    let mut bare = public_fixture("alice.pub.asc");
    bare.details.users.clear();
    assert_eq!(KeyInfo::from_public(&bare).unwrap().primary_user_id, None);
}

/// A key padded the way a flooder would: `n` user ids, each carrying a
/// signature made by another key (carol's), plus that signature on the key's
/// own user id (#857 review). rPGP's parser keeps signed user ids, so all of
/// it is in the bytes.
fn flooded(fixture: &str, n: usize) -> SignedPublicKey {
    use pgp::types::{PacketHeaderVersion, SignedUser};
    let mut key = public_fixture(fixture);
    let carol = public_fixture("carol-sign-only.pub.asc");
    let foreign = carol.details.users[0].signatures[0].clone();
    if let Some(user) = key.details.users.first_mut() {
        user.signatures.push(foreign.clone());
    }
    for i in 0..n {
        let id = pgp::packet::UserId::from_str(
            PacketHeaderVersion::New,
            format!("padding padding padding {i} <p{i}@example.org>"),
        )
        .unwrap();
        key.details
            .users
            .push(SignedUser::new(id, vec![foreign.clone()]));
    }
    key
}

fn flooded_alice() -> SignedPublicKey {
    flooded("alice.pub.asc", 200)
}

#[test]
fn merging_drops_whatever_the_primary_key_did_not_sign() {
    let alice = binary(&public_fixture("alice.pub.asc"));
    let flooded = binary(&flooded_alice());
    assert!(flooded.len() > alice.len() + 2000);
    // Into a stored copy, as a stored copy, or merged with itself: the junk never stays.
    for (stored, incoming) in [(&alice, &flooded), (&flooded, &alice), (&flooded, &flooded)] {
        let merged = merge_public(stored, incoming).unwrap();
        assert_eq!(merged, alice, "only alice's own signatures remain");
    }
    assert_eq!(
        public_key_info(&merge_public(&alice, &flooded).unwrap()).unwrap(),
        public_key_info(&alice).unwrap()
    );
}

#[test]
fn a_flooded_copy_cannot_lock_out_a_later_revocation() {
    // A stored copy padded close to the input limit (as the old merge would
    // have kept it) still takes a revocation: the merge drops the padding.
    let mut stripped = flooded("erin-revoked.pub.asc", 4000);
    stripped.details.revocation_signatures.clear();
    let stored = binary(&stripped);
    assert!(stored.len() > MAX_INPUT_BYTES / 2, "{}", stored.len());
    assert!(stored.len() <= MAX_INPUT_BYTES);
    let revoked = binary(&public_fixture("erin-revoked.pub.asc"));
    let merged = merge_public(&stored, &revoked).unwrap();
    assert!(public_key_info(&merged).unwrap().revoked);
    assert!(
        merged.len() < 10_000,
        "the padding is gone: {}",
        merged.len()
    );
}

#[test]
fn a_secret_key_takes_the_merged_public_signatures() {
    // A revocation known to the public copy reaches the secret key rebuilt
    // from it (#857 review: an older secret backup mustn't hide it).
    let secret = generate("Rebuilt <rebuilt@example.org>").unwrap();
    let key = SignedSecretKey::from_bytes(Cursor::new(secret.expose())).unwrap();
    let mut public = key.to_public_key();
    public.details.revocation_signatures.push(revocation(&key));
    let public = binary(&public);
    assert!(!secret.info().revoked);
    let rebuilt = secret.with_public_signatures(&public).unwrap();
    assert!(rebuilt.info().revoked);
    assert_eq!(rebuilt.info().fingerprint, secret.info().fingerprint);
    // Still the same secret: it signs, and the signature checks against the public copy.
    let sig = rebuilt.sign_detached(b"data").unwrap();
    verify_detached(&public, b"data", &sig).unwrap();
    // Another key's public part is refused.
    let other = binary(&public_fixture("alice.pub.asc"));
    assert!(matches!(
        secret.with_public_signatures(&other),
        Err(KeyError::DifferentKey)
    ));
}

/// A key revocation signature by the key itself, as GnuPG's revocation
/// certificate holds.
pub(crate) fn revocation(key: &SignedSecretKey) -> pgp::packet::Signature {
    use pgp::packet::{SignatureConfig, SignatureType, Subpacket, SubpacketData};
    let mut config = SignatureConfig::v4(
        SignatureType::KeyRevocation,
        key.primary_key.algorithm(),
        HashAlgorithm::Sha256,
    );
    config.hashed_subpackets = vec![
        Subpacket::regular(SubpacketData::SignatureCreationTime(
            pgp::types::Timestamp::now(),
        ))
        .unwrap(),
        Subpacket::regular(SubpacketData::IssuerFingerprint(
            key.primary_key.fingerprint(),
        ))
        .unwrap(),
    ];
    config
        .sign_key(
            &key.primary_key,
            &Password::empty(),
            key.primary_key.public_key(),
        )
        .unwrap()
}

#[test]
fn every_user_id_packet_is_listed_signed_or_not() {
    let flooded = flooded_alice();
    let mut keys = parse_keys(&binary(&flooded)).unwrap();
    let key = keys.remove(0);
    assert_eq!(key.info().user_ids.len(), 1, "only alice's own counts");
    assert_eq!(key.all_user_ids().len(), 201, "but every packet is seen");
}
