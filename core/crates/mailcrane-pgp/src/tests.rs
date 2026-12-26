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

/// Revokes every user id of `public` with a certification revocation (0x30)
/// made by `secret`, its own key, as `gpg --edit-key revuid` does.
fn revoke_user_ids(public: &mut SignedPublicKey, secret: &SignedSecretKey, password: &Password) {
    use pgp::packet::{SignatureConfig, SignatureType, Subpacket, SubpacketData};
    for user in &mut public.details.users {
        let mut config = SignatureConfig::v4(
            SignatureType::CertRevocation,
            secret.primary_key.algorithm(),
            HashAlgorithm::Sha256,
        );
        config.hashed_subpackets = vec![
            Subpacket::regular(SubpacketData::SignatureCreationTime(
                pgp::types::Timestamp::now(),
            ))
            .unwrap(),
            Subpacket::regular(SubpacketData::IssuerFingerprint(
                secret.primary_key.fingerprint(),
            ))
            .unwrap(),
        ];
        let sig = config
            .sign_certification(
                &secret.primary_key,
                secret.primary_key.public_key(),
                password,
                pgp::types::Tag::UserId,
                &user.id,
            )
            .unwrap();
        user.signatures.push(sig);
    }
}

#[test]
fn every_user_id_packet_is_listed_signed_or_not() {
    let flooded = flooded_alice();
    let mut keys = parse_keys(&binary(&flooded)).unwrap();
    let key = keys.remove(0);
    assert_eq!(key.info().user_ids.len(), 1, "only alice's own counts");
    assert_eq!(key.all_user_ids().len(), 201, "but every packet is seen");
}

fn key_ref(key_id: &str, fingerprint: &str) -> KeyRef {
    KeyRef {
        key_id: key_id.to_owned(),
        fingerprint: fingerprint.to_owned(),
    }
}

#[test]
fn decryption_ids_list_the_encryption_subkey_not_a_signing_primary() {
    // #1433: GnuPG's view (make-recipients.sh): alice's primary is [SC] and
    // her Cv25519 subkey [E].
    let key = only(&fixture("alice.pub.asc"));
    assert_eq!(
        key.info().decryption_ids,
        vec![key_ref(
            "34431318B89C8E5A",
            "3BB4B38479300C3C640AD22D34431318B89C8E5A"
        )]
    );
    // A sign-only key can't be encrypted to, so no message names it.
    assert!(only(&fixture("carol-sign-only.pub.asc"))
        .info()
        .decryption_ids
        .is_empty());
}

#[test]
fn a_key_with_no_self_signature_left_still_lists_its_decryption_keys() {
    // #1621 review: every user id revoked by the key itself, and no direct-key signature. It
    // can't be used to encrypt or sign, but mail already sent to its subkey still opens with it.
    let (alice_secret, _) =
        SignedSecretKey::from_armor_single(Cursor::new(fixture("alice.sec.asc"))).unwrap();
    let mut alice = public_fixture("alice.pub.asc");
    assert!(alice.details.direct_signatures.is_empty());
    revoke_user_ids(&mut alice, &alice_secret, &Password::empty());
    let info = KeyInfo::from_public(&alice).unwrap();
    assert!(info.user_ids.is_empty(), "the revocations verify");
    assert!(!info.can_encrypt && !info.can_sign);
    assert_eq!(
        info.decryption_ids,
        vec![key_ref(
            "34431318B89C8E5A",
            "3BB4B38479300C3C640AD22D34431318B89C8E5A"
        )]
    );
    // Alice's primary is EdDSA, which can't encrypt: not listed. A sign-only key stays out.
    let mut carol = public_fixture("carol-sign-only.pub.asc");
    carol.details.users.clear();
    carol.details.direct_signatures.clear();
    let carol = KeyInfo::from_public(&carol).unwrap();
    assert!(!carol.can_sign, "no self-signature left");
    assert!(carol.decryption_ids.is_empty());
    // Bob's RSA primary is [SC]. Revoking his user id doesn't make it a decryption key: its
    // last known flags, from the certification revoked since, still say it doesn't encrypt.
    let (bob_secret, _) =
        SignedSecretKey::from_armor_single(Cursor::new(fixture("bob-rsa.sec-protected.asc")))
            .unwrap();
    let bob_password = Password::from(std::str::from_utf8(BOB_PASSPHRASE).unwrap());
    let bob = public_fixture("bob-rsa.pub.asc");
    let signed = KeyInfo::from_public(&bob).unwrap();
    let mut revoked = bob.clone();
    assert!(revoked.details.direct_signatures.is_empty());
    revoke_user_ids(&mut revoked, &bob_secret, &bob_password);
    let revoked = KeyInfo::from_public(&revoked).unwrap();
    assert!(revoked.user_ids.is_empty(), "the revocation verifies");
    assert_eq!(revoked.decryption_ids, signed.decryption_ids);
    assert!(!signed
        .decryption_ids
        .iter()
        .any(|r| r.fingerprint == signed.fingerprint));
    // With no signature carrying flags at all, the algorithm decides, and RSA can encrypt.
    let mut bob = bob;
    bob.details.users.clear();
    let unsigned = KeyInfo::from_public(&bob).unwrap();
    assert!(unsigned
        .decryption_ids
        .iter()
        .any(|r| r.fingerprint == unsigned.fingerprint && r.key_id == unsigned.key_id));
}

#[test]
fn expired_and_revoked_subkeys_still_decrypt() {
    // #1433: they no longer encrypt, but mail sent to them before still
    // opens with them (make-recipients.sh's gpg output).
    let ivan = only(&fixture("messages/ivan-expired-subkey.sec.asc"));
    assert!(!ivan.info().can_encrypt);
    assert_eq!(
        ivan.info().decryption_ids,
        vec![key_ref(
            "D14CCE83900CD33A",
            "AB531EAF4077A5EA0F805137D14CCE83900CD33A"
        )]
    );
    let judy = only(&fixture("messages/judy-revoked-subkey.pub.asc"));
    assert!(!judy.info().can_encrypt);
    assert_eq!(
        judy.info().decryption_ids,
        vec![key_ref(
            "ECED0CC2EBE8DE45",
            "57825CC9E4F852A103FE94A6ECED0CC2EBE8DE45"
        )]
    );
}

#[test]
fn a_subkey_bound_by_someone_else_is_not_a_decryption_key() {
    // heidi's subkey appended to alice's key: its binding is heidi's, so it
    // doesn't verify against alice's primary key.
    let mut alice = public_fixture("alice.pub.asc");
    let heidi = {
        let (key, _) =
            SignedSecretKey::from_armor_single(Cursor::new(fixture("messages/heidi.sec.asc")))
                .unwrap();
        key.to_public_key()
    };
    alice.public_subkeys.extend(heidi.public_subkeys);
    let info = KeyInfo::from_public(&alice).unwrap();
    assert_eq!(
        info.decryption_ids,
        vec![key_ref(
            "34431318B89C8E5A",
            "3BB4B38479300C3C640AD22D34431318B89C8E5A"
        )]
    );
}

/// A v6 key (Ed25519, X25519 encryption subkey), as material to decrypt with.
fn v6_key() -> (SignedSecretKey, SecretKeyMaterial) {
    let mut encrypt = SubkeyParamsBuilder::default();
    encrypt
        .version(pgp::types::KeyVersion::V6)
        .key_type(KeyType::X25519)
        .can_sign(false)
        .can_encrypt(EncryptionCaps::All)
        .can_authenticate(false);
    let mut params = SecretKeyParamsBuilder::default();
    params
        .version(pgp::types::KeyVersion::V6)
        .key_type(KeyType::Ed25519)
        .can_certify(true)
        .can_sign(true)
        .can_encrypt(EncryptionCaps::None)
        .primary_user_id("Vera Example <vera@example.org>".to_owned())
        .subkeys(vec![encrypt.build().unwrap()]);
    let key = params.build().unwrap().generate(rand::rngs::OsRng).unwrap();
    let info = KeyInfo::from_public(&key.to_public_key()).unwrap();
    let bytes = Zeroizing::new(key.to_bytes().unwrap());
    (key, SecretKeyMaterial { bytes, info })
}

const PLAIN: &[u8] = b"Content-Type: text/plain\r\n\r\nv6 test\r\n";

/// A SEIPD v2 message (RFC 9580 §5.13.2) built by `seal`.
fn seipd_v2(
    seal: impl FnOnce(
        &mut pgp::composed::MessageBuilder<'_, Cursor<Vec<u8>>, pgp::composed::EncryptionSeipdV2>,
    ),
) -> Vec<u8> {
    use pgp::crypto::aead::{AeadAlgorithm, ChunkSize};
    use pgp::crypto::sym::SymmetricKeyAlgorithm;
    let mut builder = pgp::composed::MessageBuilder::from_bytes("", PLAIN).seipd_v2(
        rand::rngs::OsRng,
        SymmetricKeyAlgorithm::AES128,
        AeadAlgorithm::Ocb,
        ChunkSize::default(),
    );
    seal(&mut builder);
    builder.to_vec(rand::rngs::OsRng).unwrap()
}

#[test]
fn a_v6_recipient_is_matched_by_fingerprint_only() {
    // #1433: a v6 PKESK names a fingerprint (RFC 9580 §5.1.2).
    let (key, material) = v6_key();
    let sub = &key.secret_subkeys[0];
    let message = seipd_v2(|b| {
        b.encrypt_to_key(rand::rngs::OsRng, &sub.public_key())
            .unwrap();
    });
    let found = recipients(&message).unwrap();
    let fingerprint = format!("{:X}", sub.public_key().fingerprint());
    assert_eq!(fingerprint.len(), 64);
    assert_eq!(
        found.ids,
        vec![RecipientId::Fingerprint(fingerprint.clone())]
    );
    assert!(!found.anonymous);
    assert!(names_key(&found, material.info()));
    let decrypted = decrypt(&message, &[&material], &[]).unwrap();
    assert_eq!(decrypted.plaintext(), PLAIN);
    // Never on a prefix or on the key id alone.
    let decryption_key = &material.info().decryption_ids[0];
    assert_eq!(decryption_key.fingerprint, fingerprint);
    for prefix in [
        fingerprint[..16].to_owned(),
        fingerprint[..40].to_owned(),
        decryption_key.key_id.clone(),
    ] {
        let only_prefix = Recipients {
            ids: vec![RecipientId::Fingerprint(prefix.clone())],
            anonymous: false,
        };
        assert!(!names_key(&only_prefix, material.info()), "{prefix}");
    }
}

#[test]
fn an_anonymous_v6_recipient_names_nobody() {
    // RFC 9580 §5.1.2: a v6 PKESK with no fingerprint is anonymous.
    let (key, material) = v6_key();
    let sub = &key.secret_subkeys[0];
    let message = seipd_v2(|b| {
        b.encrypt_to_key_anonymous(rand::rngs::OsRng, &sub.public_key())
            .unwrap();
    });
    let found = recipients(&message).unwrap();
    assert!(found.anonymous);
    assert!(found.ids.is_empty());
    assert!(!names_key(&found, material.info()));
    assert_eq!(
        decrypt(&message, &[&material], &[]).unwrap().plaintext(),
        PLAIN
    );
}

#[test]
fn v6_and_several_password_packets_are_password_only() {
    // #1429: v6 SKESKs (RFC 9580 §5.3) with SEIPD v2, two of them; and two
    // v4 SKESKs with SEIPD v1. No PKESK, so no key can open either.
    let (_, material) = v6_key();
    let s2k = || StringToKey::new_default(rand::rngs::OsRng);
    let v6 = seipd_v2(|b| {
        for pw in ["one example", "two example"] {
            b.encrypt_with_password(rand::rngs::OsRng, s2k(), &Password::from(pw))
                .unwrap();
        }
    });
    let mut builder = pgp::composed::MessageBuilder::from_bytes("", PLAIN).seipd_v1(
        rand::rngs::OsRng,
        pgp::crypto::sym::SymmetricKeyAlgorithm::AES128,
    );
    for pw in ["one example", "two example"] {
        builder
            .encrypt_with_password(s2k(), &Password::from(pw))
            .unwrap();
    }
    let v4 = builder.to_vec(rand::rngs::OsRng).unwrap();
    for (name, message) in [("v6", v6), ("v4", v4)] {
        assert_eq!(
            recipients(&message).unwrap_err(),
            MessageError::PassphraseOnly,
            "{name}"
        );
        assert_eq!(
            decrypt(&message, &[&material], &[]).unwrap_err(),
            MessageError::PassphraseOnly,
            "{name}"
        );
    }
}

#[test]
fn an_encrypted_message_with_no_session_key_packet_is_not_password_only() {
    // #1429 tricky input: SEIPD with no ESK at all (rPGP's esk_less_roundtrip).
    // It's neither for a password nor for a key; pinned as rPGP reads it.
    let (_, material) = v6_key();
    let message = seipd_v2(|b| {
        b.set_session_key(vec![1u8; 16].into()).unwrap();
    });
    let found = recipients(&message).unwrap();
    assert_eq!(found, Recipients::default());
    assert_eq!(
        decrypt(&message, &[&material], &[]).unwrap_err(),
        MessageError::NoKey
    );
}

// --- Locked secret export (#2030) ---

const EXPORT_PASSPHRASE: &[u8] = b"example export passphrase";

fn alice_material() -> SecretKeyMaterial {
    unlock(only(&fixture("alice.sec.asc")), None).unwrap()
}

/// The packets of a binary OpenPGP stream as (tag, body), read by hand from
/// the headers (RFC 9580 §4.2), not by rPGP: the oracle for what's on the wire.
fn raw_packets(mut bytes: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut packets = Vec::new();
    while let Some((&first, rest)) = bytes.split_first() {
        assert!(first & 0x80 != 0, "not a packet header");
        let (tag, len, rest) = if first & 0x40 != 0 {
            let tag = first & 0x3f;
            match rest[0] {
                n @ 0..=191 => (tag, usize::from(n), &rest[1..]),
                n @ 192..=223 => (
                    tag,
                    ((usize::from(n) - 192) << 8) + usize::from(rest[1]) + 192,
                    &rest[2..],
                ),
                255 => (
                    tag,
                    u32::from_be_bytes(rest[1..5].try_into().unwrap()) as usize,
                    &rest[5..],
                ),
                _ => panic!("partial body length in a key"),
            }
        } else {
            let tag = (first >> 2) & 0x0f;
            match first & 3 {
                0 => (tag, usize::from(rest[0]), &rest[1..]),
                1 => (
                    tag,
                    usize::from(u16::from_be_bytes([rest[0], rest[1]])),
                    &rest[2..],
                ),
                2 => (
                    tag,
                    u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize,
                    &rest[4..],
                ),
                _ => panic!("indeterminate length in a key"),
            }
        };
        packets.push((tag, rest[..len].to_vec()));
        bytes = &rest[len..];
    }
    packets
}

/// The binary body of an ASCII-armored block, decoded by hand.
fn dearmor(armored: &[u8]) -> Vec<u8> {
    let text = std::str::from_utf8(armored).unwrap();
    let body: String = text
        .lines()
        .skip_while(|l| !l.starts_with("-----BEGIN"))
        .skip(1)
        .skip_while(|l| !l.trim().is_empty())
        .take_while(|l| !l.starts_with("-----END") && !l.starts_with('='))
        .map(str::trim)
        .collect();
    base64_decode(&body).unwrap()
}

/// The S2K usage octet of every secret key and subkey packet in `armored`
/// (RFC 9580 §5.5.3): each secret packet starts with its public packet's
/// body, and the octet right after it says how the secret part is protected.
fn s2k_usage_octets(armored: &[u8], public: &[u8]) -> Vec<u8> {
    let secret: Vec<_> = raw_packets(&dearmor(armored))
        .into_iter()
        .filter(|(tag, _)| *tag == 5 || *tag == 7)
        .collect();
    let public: Vec<_> = raw_packets(public)
        .into_iter()
        .filter(|(tag, _)| *tag == 6 || *tag == 14)
        .collect();
    assert_eq!(secret.len(), public.len());
    secret
        .iter()
        .zip(&public)
        .map(|((_, s), (_, p))| {
            assert!(
                s.starts_with(p),
                "the secret packet starts with its public body"
            );
            s[p.len()]
        })
        .collect()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn a_locked_export_unlocks_with_its_passphrase_only() {
    let material = alice_material();
    let armored = export_secret_locked(&material, EXPORT_PASSPHRASE).unwrap();
    assert!(armored.starts_with(b"-----BEGIN PGP PRIVATE KEY BLOCK-----"));
    let parsed = || only(&armored);
    assert_eq!(parsed().secret_state(), SecretState::Locked);
    assert_eq!(parsed().info().fingerprint, gpg_fingerprint("alice"));
    assert_eq!(
        unlock(parsed(), None).unwrap_err(),
        KeyError::PassphraseRequired
    );
    assert_eq!(
        unlock(parsed(), Some(b"example export passphrasf")).unwrap_err(),
        KeyError::WrongPassphrase
    );
    let again = unlock(parsed(), Some(EXPORT_PASSPHRASE)).unwrap();
    assert_eq!(again.info().fingerprint, material.info().fingerprint);
    let sig = again.sign_detached(b"a short test text").unwrap();
    verify_detached(
        &material.public_key_bytes().unwrap(),
        b"a short test text",
        &sig,
    )
    .unwrap();
}

#[test]
fn every_secret_packet_of_a_locked_export_is_encrypted() {
    let material = alice_material();
    let armored = export_secret_locked(&material, EXPORT_PASSPHRASE).unwrap();
    let public = material.public_key_bytes().unwrap();
    let octets = s2k_usage_octets(&armored, &public);
    // The primary key and alice's encryption subkey: S2K usage 254, AES-256
    // (cipher 9) and an iterated and salted S2K (type 3) with SHA-256 (hash 8).
    assert_eq!(octets, vec![254, 254]);
    for (tag, body) in raw_packets(&dearmor(&armored)) {
        if tag == 5 || tag == 7 {
            let public_len = raw_packets(&public)
                .into_iter()
                .find(|(_, p)| body.starts_with(p))
                .unwrap()
                .1
                .len();
            assert_eq!(&body[public_len..public_len + 4], &[254, 9, 3, 8]);
        }
    }
    // The unprotected input, read the same way: the oracle sees usage 0 there.
    let plain = s2k_usage_octets(&fixture("alice.sec.asc"), &public);
    assert_eq!(plain, vec![0, 0]);
}

#[test]
fn a_locked_export_holds_neither_the_key_nor_the_passphrase_in_clear() {
    let material = alice_material();
    let armored = export_secret_locked(&material, EXPORT_PASSPHRASE).unwrap();
    assert!(!contains(&armored, EXPORT_PASSPHRASE));
    let binary = dearmor(&armored);
    assert!(!contains(&binary, EXPORT_PASSPHRASE));
    // No secret key packet body of the unlocked key appears in the export:
    // the secret material after the S2K usage octet is all different.
    let public = material.public_key_bytes().unwrap();
    let unlocked = raw_packets(material.expose());
    for (tag, body) in unlocked.iter().filter(|(t, _)| *t == 5 || *t == 7) {
        let public_len = raw_packets(&public)
            .into_iter()
            .find(|(_, p)| body.starts_with(p))
            .unwrap()
            .1
            .len();
        let secret = &body[public_len + 1..];
        assert!(!contains(&binary, secret), "tag {tag}");
        assert!(!contains(&armored, secret), "tag {tag}");
    }
    assert!(!contains(&binary, material.expose()));
}

#[test]
fn a_new_passphrase_is_checked_before_any_s2k_work() {
    let material = alice_material();
    assert_eq!(
        export_secret_locked(&material, b"").unwrap_err(),
        KeyError::PassphraseEmpty
    );
    assert_eq!(
        export_secret_locked(&material, b"7 bytes").unwrap_err(),
        KeyError::PassphraseTooShort
    );
    assert_eq!(
        export_secret_locked(&material, &[b'a'; MAX_PASSPHRASE_BYTES + 1]).unwrap_err(),
        KeyError::PassphraseTooLong
    );
}

#[test]
fn awkward_passphrases_round_trip_as_the_bytes_given() {
    let material = alice_material();
    let nfc = "Pässwörter für Tests".as_bytes().to_vec();
    let nfd = "Pa\u{308}sswo\u{308}rter fu\u{308}r Tests"
        .as_bytes()
        .to_vec();
    assert_ne!(nfc, nfd);
    let cases: Vec<Vec<u8>> = vec![
        b"8 bytes!".to_vec(),
        vec![b'x'; MAX_PASSPHRASE_BYTES],
        nfc.clone(),
        nfd.clone(),
        b"with a \0 NUL inside".to_vec(),
        b"-----BEGIN PGP PRIVATE KEY BLOCK-----\n\n=abcd".to_vec(),
    ];
    for pass in &cases {
        let armored = export_secret_locked(&material, pass).unwrap();
        let again = unlock(only(&armored), Some(pass)).unwrap();
        assert_eq!(again.info().fingerprint, material.info().fingerprint);
    }
    // The other form of the same text is another passphrase.
    let armored = export_secret_locked(&material, &nfc).unwrap();
    assert_eq!(
        unlock(only(&armored), Some(&nfd)).unwrap_err(),
        KeyError::WrongPassphrase
    );
}

#[test]
fn a_generated_and_a_locked_rsa_key_both_export() {
    let generated = generate("Test Example <test@example.org>").unwrap();
    let bob = unlock(
        only(&fixture("bob-rsa.sec-protected.asc")),
        Some(BOB_PASSPHRASE),
    )
    .unwrap();
    for material in [generated, bob] {
        let armored = export_secret_locked(&material, EXPORT_PASSPHRASE).unwrap();
        let public = material.public_key_bytes().unwrap();
        assert!(s2k_usage_octets(&armored, &public)
            .iter()
            .all(|&o| o == 254));
        let again = unlock(only(&armored), Some(EXPORT_PASSPHRASE)).unwrap();
        assert_eq!(again.info().fingerprint, material.info().fingerprint);
    }
}

/// An Argon2 S2K (RFC 9580 §3.7.1.4) with memory exponent `m_enc` (2^m_enc KiB, RFC 9106 §3.1) and
/// `t` passes, over junk data: nothing derived from it could decrypt.
fn argon2_params(m_enc: u8, t: u8) -> SecretParams {
    use pgp::crypto::aead::AeadAlgorithm;
    use pgp::crypto::sym::SymmetricKeyAlgorithm;
    let params = S2kParams::Aead {
        sym_alg: SymmetricKeyAlgorithm::AES256,
        aead_mode: AeadAlgorithm::Ocb,
        s2k: StringToKey::Argon2 {
            salt: [7; 16],
            t,
            p: 1,
            m_enc,
        },
        nonce: vec![0; 15].into(),
    };
    SecretParams::Encrypted(pgp::types::EncryptedSecretParams::new(
        vec![0x5a; 48].into(),
        params,
    ))
}

/// alice's key with its primary secret part replaced by an Argon2 S2K
/// (RFC 9580 §3.7.1.4) with memory exponent `m_enc` and `t` passes.
fn argon2_locked_alice(m_enc: u8, t: u8) -> Vec<u8> {
    let (mut key, _) =
        SignedSecretKey::from_armor_single(Cursor::new(fixture("alice.sec.asc"))).unwrap();
    key.primary_key = pgp::packet::SecretKey::new(
        key.primary_key.public_key().clone(),
        argon2_params(m_enc, t),
    )
    .unwrap();
    key.to_armored_bytes(ArmorOptions::default()).unwrap()
}

/// alice's key with its primary secret part left unprotected and its first subkey's replaced by an
/// Argon2 S2K with memory exponent `m_enc` and `t` passes.
fn argon2_locked_alice_subkey(m_enc: u8, t: u8) -> Vec<u8> {
    let (mut key, _) =
        SignedSecretKey::from_armor_single(Cursor::new(fixture("alice.sec.asc"))).unwrap();
    let sub = key.secret_subkeys.first_mut().unwrap();
    sub.key = pgp::packet::SecretSubkey::new(sub.key.public_key().clone(), argon2_params(m_enc, t))
        .unwrap();
    key.to_armored_bytes(ArmorOptions::default()).unwrap()
}

#[test]
fn an_argon2_protection_asking_too_much_is_too_costly_not_a_crash() {
    // Above the cap of 2^18 KiB (256 MiB) or 16 passes, from the spec of #2116. 2^21 KiB (2 GiB)
    // is RFC 9106 §4's first choice; 2^32 and up overflow in rPGP before its own limit (2^40 is a
    // panic in a debug build). None is a wrong passphrase, nor a generic `Unsupported`: retyping
    // can't help, and the user is told what to do instead. All are refused before any
    // derivation: none of these allocates a byte of Argon2 memory.
    for (m_enc, t) in [
        (255, 1),
        (40, 1),
        (32, 1),
        (31, 1),
        (22, 1),
        (21, 1),
        (19, 1),
        (19, 16),
        (10, 17),
        (10, 64),
        (8, 255),
        (21, 255),
    ] {
        let armored = argon2_locked_alice(m_enc, t);
        let key = only(&armored);
        assert_eq!(key.secret_state(), SecretState::Locked);
        assert_eq!(
            check_unlock_cost(std::slice::from_ref(&key)),
            Err(KeyError::TooCostly),
            "m_enc {m_enc}, t {t}"
        );
        assert_eq!(
            unlock(key, Some(EXPORT_PASSPHRASE)).unwrap_err(),
            KeyError::TooCostly,
            "m_enc {m_enc}, t {t}"
        );
    }
}

#[test]
fn an_argon2_protection_within_the_cap_is_tried() {
    // Within the cap the passphrase is checked (here the data is junk, so
    // it's refused, but not as too costly).
    let key = only(&argon2_locked_alice(8, 1));
    assert_eq!(
        unlock(key, Some(EXPORT_PASSPHRASE)).unwrap_err(),
        KeyError::WrongPassphrase
    );
    // At the cap exactly (2^18 KiB, 16 passes) the cost check lets it through to the passphrase
    // check. Only the gate is run: a real derivation would take 256 MiB sixteen times over, too
    // much for a test run on a laptop.
    for (m_enc, t) in [
        (MAX_ARGON2_MEMORY_EXPONENT, 1),
        (8, MAX_ARGON2_PASSES),
        (18, 16),
    ] {
        let key = only(&argon2_locked_alice(m_enc, t));
        assert_eq!(
            check_unlock_cost(std::slice::from_ref(&key)),
            Ok(()),
            "m_enc {m_enc}, t {t}"
        );
    }
}

#[test]
fn a_costly_subkey_or_a_costly_second_key_refuses_the_whole_file() {
    // A cheap (unprotected) primary key with a 2 GiB subkey.
    let key = only(&argon2_locked_alice_subkey(21, 1));
    assert_eq!(key.secret_state(), SecretState::Locked);
    assert_eq!(
        check_unlock_cost(std::slice::from_ref(&key)),
        Err(KeyError::TooCostly)
    );
    assert_eq!(
        unlock(key, Some(EXPORT_PASSPHRASE)).unwrap_err(),
        KeyError::TooCostly
    );
    // Two keys in one file, the first fine, the second costly.
    let keys = [
        only(&fixture("alice.sec.asc")),
        only(&argon2_locked_alice(21, 1)),
    ];
    assert_eq!(check_unlock_cost(&keys), Err(KeyError::TooCostly));
    // A cheap subkey within the cap is tried.
    assert_eq!(
        check_unlock_cost(&[only(&argon2_locked_alice_subkey(8, 1))]),
        Ok(())
    );
}

/// The `pgp_key_parse` fuzz seeds this crate writes (#2030), in `tests/fixtures/pgp/`: alice's key
/// as [`export_secret_locked`] writes it with [`EXPORT_PASSPHRASE`] (it is parsed again on
/// re-import), and alice's key behind an Argon2 S2K asking for 2^40 KiB, far past any cap.
const LOCKED_EXPORT_SEED: &str = "alice-export-locked.sec.asc";
const ARGON2_SEED: &str = "alice-argon2-costly.sec.asc";
const ARGON2_SEED_EXPONENT: u8 = 40;

/// Writes the two seeds again. Run by hand only, to change them (the export's salt is random, so
/// every run changes the file): `cargo test -p mailcrane-pgp -- --ignored write_fuzz_seeds`.
#[test]
#[ignore = "writes fixtures"]
fn write_fuzz_seeds() {
    let dir = format!("{}/../../../tests/fixtures/pgp", env!("CARGO_MANIFEST_DIR"));
    let alice = unlock(only(&fixture("alice.sec.asc")), None).unwrap();
    let locked = export_secret_locked(&alice, EXPORT_PASSPHRASE).unwrap();
    std::fs::write(format!("{dir}/{LOCKED_EXPORT_SEED}"), &*locked).unwrap();
    let costly = argon2_locked_alice(ARGON2_SEED_EXPONENT, 1);
    std::fs::write(format!("{dir}/{ARGON2_SEED}"), costly).unwrap();
}

#[test]
fn the_fuzz_seeds_are_what_they_claim() {
    // The locked export parses as a locked key and unlocks to alice with its passphrase.
    let alice = only(&fixture("alice.sec.asc")).info().fingerprint.clone();
    let locked = only(&fixture(LOCKED_EXPORT_SEED));
    assert_eq!(locked.secret_state(), SecretState::Locked);
    assert_eq!(locked.info().fingerprint, alice);
    assert_eq!(
        unlock(locked, Some(EXPORT_PASSPHRASE))
            .unwrap()
            .info()
            .fingerprint,
        alice
    );
    // The Argon2 one parses, and is refused before any derivation, whatever cap #2116 settles.
    let keys = parse_keys(&fixture(ARGON2_SEED)).unwrap();
    assert_eq!(check_unlock_cost(&keys), Err(KeyError::TooCostly));
    let [costly] = <[ParsedKey; 1]>::try_from(keys).ok().unwrap();
    assert_eq!(costly.secret_state(), SecretState::Locked);
    assert_eq!(
        unlock(costly, Some(EXPORT_PASSPHRASE)).unwrap_err(),
        KeyError::TooCostly
    );
}

/// [`check_unlock_cost`] of `n` keys like [`argon2_locked_alice`], each parsed on its own: armored
/// blocks put one after another in a file parse as the first block only.
fn argon2_file(n: usize, m_enc: u8, t: u8) -> Result<(), KeyError> {
    let one = argon2_locked_alice(m_enc, t);
    let keys: Vec<ParsedKey> = (0..n).map(|_| only(&one)).collect();
    check_unlock_cost(&keys)
}

/// `n` parsed copies of one key (armored blocks put one after another parse as the first only).
fn copies(n: usize, armored: &[u8]) -> Vec<ParsedKey> {
    (0..n).map(|_| only(armored)).collect()
}

/// `keys` keys, each [`argon2_key_with_parts`] of `parts`, in one file.
fn argon2_keys(keys: usize, parts: usize, m_enc: u8, t: u8) -> Result<(), KeyError> {
    check_unlock_cost(&copies(keys, &argon2_key_with_parts(parts, m_enc, t)))
}

/// alice's key with `parts` Argon2-protected parts: the primary key and `parts - 1` subkeys, the
/// first subkey copied as often as needed.
fn argon2_key_with_parts(parts: usize, m_enc: u8, t: u8) -> Vec<u8> {
    let (mut key, _) =
        SignedSecretKey::from_armor_single(Cursor::new(fixture("alice.sec.asc"))).unwrap();
    key.primary_key = pgp::packet::SecretKey::new(
        key.primary_key.public_key().clone(),
        argon2_params(m_enc, t),
    )
    .unwrap();
    let mut sub = key.secret_subkeys.first().unwrap().clone();
    sub.key = pgp::packet::SecretSubkey::new(sub.key.public_key().clone(), argon2_params(m_enc, t))
        .unwrap();
    key.secret_subkeys = vec![sub; parts - 1];
    key.to_armored_bytes(ArmorOptions::default()).unwrap()
}

#[test]
fn one_file_is_capped_in_protected_parts_and_in_argon2_work() {
    // At the per-part cap, two parts fit the file's budget and a third doesn't: each part is within
    // its own cap, so it's the file's work in all, not `TooCostly`.
    let max = (MAX_ARGON2_MEMORY_EXPONENT, MAX_ARGON2_PASSES);
    assert_eq!(argon2_file(2, max.0, max.1), Ok(()));
    assert_eq!(
        argon2_file(3, max.0, max.1),
        Err(KeyError::TooCostlyTogether)
    );
    // Cheap parts: the per-key and the per-file count caps (#2117), from the numbers in the spec
    // and the packets built, not from `protected_parts`.
    let too_many = Err(KeyError::Unsupported {
        what: "this many passphrase-protected keys in one file",
    });
    // 6 keys of a primary and 2 subkeys (18 parts) import: more than one key's cap in all.
    assert_eq!(argon2_keys(6, 3, 8, 1), Ok(()));
    // One key: 16 parts pass, 17 are refused.
    assert_eq!(argon2_keys(1, 16, 8, 1), Ok(()));
    assert_eq!(argon2_keys(1, 17, 8, 1), too_many);
    // The file: 64 parts over several keys pass, 65 are refused.
    assert_eq!(argon2_keys(4, 16, 8, 1), Ok(()));
    assert_eq!(argon2_keys(5, 16, 8, 1), too_many);
    let mut sixty_five = copies(4, &argon2_key_with_parts(16, 8, 1));
    sixty_five.push(only(&argon2_locked_alice(8, 1)));
    assert_eq!(check_unlock_cost(&sixty_five), too_many);
    // MAX_KEYS keys with one part each: refused by the file cap.
    assert_eq!(argon2_file(MAX_KEYS, 8, 1), too_many);
    // Unprotected and public-only keys count nothing.
    let mut mixed = copies(4, &argon2_key_with_parts(16, 8, 1));
    mixed.push(only(&fixture("alice.pub.asc")));
    mixed.extend(parse_keys(&fixture("alice.sec.asc")).unwrap());
    assert_eq!(check_unlock_cost(&mixed), Ok(()));
    // One part over its own cap is refused as before.
    assert_eq!(argon2_file(1, max.0 + 1, 1), Err(KeyError::TooCostly));
    // Unprotected keys cost nothing.
    assert_eq!(
        check_unlock_cost(&parse_keys(&fixture("alice.sec.asc")).unwrap()),
        Ok(())
    );
}

#[test]
fn parts_each_within_the_cap_but_over_it_together_are_too_costly_together() {
    // Review's case on #2526: three parts at 256 MiB and 11 passes each, 33 * 2^18 KiB of work in
    // all, over the file's 32 * 2^18. Every part meets the "256 MiB or less, 16 passes or fewer"
    // that `TooCostly` tells the user to re-export at, so the file gets its own refusal.
    let (m_enc, t) = (MAX_ARGON2_MEMORY_EXPONENT, 11);
    assert_eq!(argon2_file(1, m_enc, t), Ok(()));
    assert_eq!(argon2_file(2, m_enc, t), Ok(()));
    assert_eq!(argon2_file(3, m_enc, t), Err(KeyError::TooCostlyTogether));
    // A primary key and its subkey protected in one key, and a second key: the same three parts.
    let (mut both, _) =
        SignedSecretKey::from_armor_single(Cursor::new(argon2_locked_alice(m_enc, t))).unwrap();
    let sub = both.secret_subkeys.first_mut().unwrap();
    sub.key = pgp::packet::SecretSubkey::new(sub.key.public_key().clone(), argon2_params(m_enc, t))
        .unwrap();
    let both = only(&both.to_armored_bytes(ArmorOptions::default()).unwrap());
    assert_eq!(check_unlock_cost(std::slice::from_ref(&both)), Ok(()));
    let keys = [both, only(&argon2_locked_alice(m_enc, t))];
    assert_eq!(check_unlock_cost(&keys), Err(KeyError::TooCostlyTogether));
    // One part over its own cap is still `TooCostly`, even in a file over the work cap too.
    let keys = [
        only(&argon2_locked_alice(m_enc, t)),
        only(&argon2_locked_alice(m_enc, t)),
        only(&argon2_locked_alice(m_enc + 1, t)),
    ];
    assert_eq!(check_unlock_cost(&keys), Err(KeyError::TooCostly));
}

proptest::proptest! {
    // Each case derives four 16 MiB S2Ks: few cases, every length in range.
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(4))]

    /// Any passphrase of an accepted length round-trips, and one bit off is
    /// a wrong passphrase.
    #[test]
    fn any_passphrase_round_trips_and_one_bit_off_fails(
        pass in proptest::collection::vec(proptest::prelude::any::<u8>(), MIN_PASSPHRASE_BYTES..=MAX_PASSPHRASE_BYTES),
        bit in proptest::prelude::any::<usize>(),
    ) {
        let material = alice_material();
        let armored = export_secret_locked(&material, &pass).unwrap();
        let again = unlock(only(&armored), Some(&pass)).unwrap();
        proptest::prop_assert_eq!(&again.info().fingerprint, &material.info().fingerprint);
        let mut off = pass.clone();
        let bit = bit % (off.len() * 8);
        off[bit / 8] ^= 1 << (bit % 8);
        proptest::prop_assert_eq!(unlock(only(&armored), Some(&off)).unwrap_err(), KeyError::WrongPassphrase);
    }
}
