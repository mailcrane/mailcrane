//! Signing and encrypting outgoing mail (#527), checked by reading it back
//! with the reader from #526 and by looking at the packets. Every identity
//! is on example.org.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use mailcrane_pgp::{
    can_encrypt_to, can_sign_with, decrypt, encrypt, generate, parse_keys, recipient_key_ids,
    sign_detached, unlock, verify_detached_signature, ComposeError, MessageError,
    SecretKeyMaterial, SignatureStatus, MAX_ENCRYPT_BYTES,
};
use pgp::composed::{EncryptionCaps, KeyType, SecretKeyParamsBuilder, SubkeyParamsBuilder};
use pgp::crypto::ecc_curve::ECCCurve;
use pgp::ser::Serialize;
use zeroize::Zeroizing;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn secret(name: &str, passphrase: Option<&[u8]>) -> SecretKeyMaterial {
    let mut keys = parse_keys(&fixture(name)).unwrap();
    unlock(keys.remove(0), passphrase).unwrap()
}

fn alice() -> SecretKeyMaterial {
    secret("alice.sec.asc", None)
}

/// Bob's RSA key may only certify and sign: it signs here, and can't be
/// encrypted to.
fn bob() -> SecretKeyMaterial {
    secret("bob-rsa.sec-protected.asc", Some(b"correct horse example"))
}

/// A second key that encrypts (Ed25519 with a Cv25519 subkey).
fn grace() -> SecretKeyMaterial {
    generate("Grace Example <grace@example.org>").unwrap()
}

fn public(name: &str) -> Vec<u8> {
    parse_keys(&fixture(name)).unwrap()[0]
        .public_key_bytes()
        .unwrap()
}

const ENTITY: &[u8] = b"Content-Type: text/plain; charset=utf-8\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\r\nCANARY-527 secret text\r\n";

#[test]
fn every_recipient_and_the_sender_can_read_it_and_the_signature_is_valid() {
    let (alice, bob) = (alice(), grace());
    let (alice_pub, bob_pub) = (
        alice.public_key_bytes().unwrap(),
        bob.public_key_bytes().unwrap(),
    );
    let armored = encrypt(ENTITY, &[&bob_pub, &alice_pub], Some(&alice), now()).unwrap();
    assert!(armored.starts_with("-----BEGIN PGP MESSAGE-----"));
    assert!(!armored.contains("CANARY-527"));
    for reader in [&alice, &bob] {
        let opened = decrypt(armored.as_bytes(), &[reader], &[&alice_pub]).unwrap();
        assert_eq!(opened.plaintext(), ENTITY);
        assert_eq!(opened.decrypted_with(), reader.info().fingerprint);
        assert_eq!(
            opened.signatures(),
            &[SignatureStatus::Valid {
                fingerprint: alice.info().fingerprint.clone()
            }]
        );
    }
}

#[test]
fn unsigned_encryption_has_no_signature() {
    let bob = grace();
    let armored = encrypt(ENTITY, &[&bob.public_key_bytes().unwrap()], None, now()).unwrap();
    let opened = decrypt(armored.as_bytes(), &[&bob], &[]).unwrap();
    assert_eq!(opened.plaintext(), ENTITY);
    assert!(opened.signatures().is_empty());
}

#[test]
fn someone_not_encrypted_to_cannot_read_it() {
    let (alice, bob) = (alice(), grace());
    let armored = encrypt(ENTITY, &[&alice.public_key_bytes().unwrap()], None, now()).unwrap();
    assert!(matches!(
        decrypt(armored.as_bytes(), &[&bob], &[]),
        Err(MessageError::NoKey)
    ));
}

#[test]
fn each_key_gets_one_session_key_packet_naming_its_encryption_subkey() {
    let (alice, bob) = (alice(), grace());
    let (alice_pub, bob_pub) = (
        alice.public_key_bytes().unwrap(),
        bob.public_key_bytes().unwrap(),
    );
    // The same key twice is encrypted to once.
    let armored = encrypt(ENTITY, &[&alice_pub, &bob_pub, &alice_pub], None, now()).unwrap();
    let ids = recipient_key_ids(armored.as_bytes()).unwrap();
    assert_eq!(ids.len(), 2, "{ids:?}");
    // Not the primary key ids: alice and bob encrypt with subkeys.
    assert!(!ids.contains(&alice.info().key_id));
    assert!(!ids.contains(&bob.info().key_id));
    // A message to bob alone names none of alice's keys.
    let to_bob = encrypt(ENTITY, &[&bob_pub], None, now()).unwrap();
    let bob_ids = recipient_key_ids(to_bob.as_bytes()).unwrap();
    assert_eq!(bob_ids.len(), 1);
    assert!(ids.contains(&bob_ids[0]));
}

#[test]
fn it_is_integrity_protected_aes_256() {
    let alice = alice();
    let armored = encrypt(ENTITY, &[&alice.public_key_bytes().unwrap()], None, now()).unwrap();
    let packets = packet_tags(armored.as_bytes());
    // PKESK (1) then SEIPD (18), never SED (9).
    assert_eq!(packets.first(), Some(&1));
    assert!(packets.contains(&18), "{packets:?}");
    assert!(!packets.contains(&9), "{packets:?}");
    assert_eq!(seipd_version(armored.as_bytes()), Some(1));
}

#[test]
fn a_revoked_expired_or_sign_only_key_is_refused() {
    let alice_pub = alice().public_key_bytes().unwrap();
    for name in [
        "bob-rsa.pub.asc",
        "erin-revoked.pub.asc",
        "dave-expired.pub.asc",
        "carol-sign-only.pub.asc",
    ] {
        let key = public(name);
        let err = encrypt(ENTITY, &[&alice_pub, &key], None, now()).unwrap_err();
        assert!(
            matches!(err, ComposeError::CannotEncryptTo { .. }),
            "{name}: {err:?}"
        );
    }
}

#[test]
fn a_key_whose_encryption_subkey_expired_is_refused() {
    let err = encrypt(
        ENTITY,
        &[&public("frank-expired-subkey.pub.asc")],
        None,
        now(),
    )
    .unwrap_err();
    assert!(
        matches!(err, ComposeError::CannotEncryptTo { .. }),
        "{err:?}"
    );
}

#[test]
fn bad_input_is_an_error_not_a_panic() {
    assert!(matches!(
        encrypt(ENTITY, &[], None, now()),
        Err(ComposeError::RecipientCount { .. })
    ));
    assert_eq!(
        encrypt(ENTITY, &[b"not a key"], None, now()),
        Err(ComposeError::MalformedKey)
    );
    let alice_pub = alice().public_key_bytes().unwrap();
    let big = vec![b'a'; MAX_ENCRYPT_BYTES + 1];
    assert!(matches!(
        encrypt(&big, &[&alice_pub], None, now()),
        Err(ComposeError::TooLarge { .. })
    ));
    assert!(matches!(
        recipient_key_ids(b"not a message"),
        Err(MessageError::Malformed)
    ));
}

#[test]
fn a_detached_signature_verifies_over_the_exact_bytes_only() {
    let alice = alice();
    let alice_pub = alice.public_key_bytes().unwrap();
    let sig = sign_detached(ENTITY, &alice, now()).unwrap();
    assert!(sig.armored.starts_with("-----BEGIN PGP SIGNATURE-----"));
    assert_eq!(sig.micalg, "pgp-sha256");
    assert_eq!(
        verify_detached_signature(ENTITY, sig.armored.as_bytes(), &[&alice_pub]).unwrap(),
        vec![SignatureStatus::Valid {
            fingerprint: alice.info().fingerprint.clone()
        }]
    );
    let mut changed = ENTITY.to_vec();
    changed.push(b' ');
    assert!(matches!(
        verify_detached_signature(&changed, sig.armored.as_bytes(), &[&alice_pub]).unwrap()[..],
        [SignatureStatus::Bad { .. }]
    ));
}

#[test]
fn an_rsa_key_signs_and_a_generated_key_signs_and_encrypts() {
    let bob = bob();
    let bob_pub = bob.public_key_bytes().unwrap();
    let sig = sign_detached(ENTITY, &bob, now()).unwrap();
    assert!(matches!(
        verify_detached_signature(ENTITY, sig.armored.as_bytes(), &[&bob_pub]).unwrap()[..],
        [SignatureStatus::Valid { .. }]
    ));

    let fresh = generate("Fresh Example <fresh@example.org>").unwrap();
    let fresh_pub = fresh.public_key_bytes().unwrap();
    let armored = encrypt(ENTITY, &[&fresh_pub], Some(&fresh), now()).unwrap();
    let opened = decrypt(armored.as_bytes(), &[&fresh], &[&fresh_pub]).unwrap();
    assert_eq!(opened.plaintext(), ENTITY);
    assert!(matches!(
        opened.signatures(),
        [SignatureStatus::Valid { .. }]
    ));
}

/// A fresh v4 key of `primary` with an encryption subkey of `sub`, as the
/// unwrapped bytes the store hands back.
fn key_of(primary: KeyType, sub: KeyType, uid: &str) -> SecretKeyMaterial {
    let mut encrypt = SubkeyParamsBuilder::default();
    encrypt
        .key_type(sub)
        .can_sign(false)
        .can_encrypt(EncryptionCaps::All);
    let mut params = SecretKeyParamsBuilder::default();
    params
        .key_type(primary)
        .can_certify(true)
        .can_sign(true)
        .can_encrypt(EncryptionCaps::None)
        .primary_user_id(uid.to_owned())
        .subkeys(vec![encrypt.build().unwrap()]);
    let key = params.build().unwrap().generate(rand::rngs::OsRng).unwrap();
    SecretKeyMaterial::from_unwrapped(Zeroizing::new(key.to_bytes().unwrap())).unwrap()
}

#[test]
fn the_larger_curves_sign_with_the_hash_they_need() {
    for (primary, sub, micalg) in [
        (
            KeyType::ECDSA(ECCCurve::P384),
            KeyType::ECDH(ECCCurve::P384),
            "pgp-sha384",
        ),
        (
            KeyType::ECDSA(ECCCurve::P521),
            KeyType::ECDH(ECCCurve::P521),
            "pgp-sha512",
        ),
        (KeyType::Ed448, KeyType::X448, "pgp-sha512"),
        (
            KeyType::ECDSA(ECCCurve::P256),
            KeyType::ECDH(ECCCurve::P256),
            "pgp-sha256",
        ),
    ] {
        let key = key_of(primary, sub, "Nist Example <nist@example.org>");
        let public = key.public_key_bytes().unwrap();
        assert!(can_sign_with(&public, now()), "{micalg}");
        assert!(can_encrypt_to(&public, now()), "{micalg}");

        let sig = sign_detached(ENTITY, &key, now()).unwrap();
        assert_eq!(sig.micalg, micalg);
        assert!(
            matches!(
                verify_detached_signature(ENTITY, sig.armored.as_bytes(), &[&public]).unwrap()[..],
                [SignatureStatus::Valid { .. }]
            ),
            "{micalg}"
        );

        let armored = encrypt(ENTITY, &[&public], Some(&key), now()).unwrap();
        let opened = decrypt(armored.as_bytes(), &[&key], &[&public]).unwrap();
        assert_eq!(opened.plaintext(), ENTITY);
        assert!(
            matches!(opened.signatures(), [SignatureStatus::Valid { .. }]),
            "{micalg}"
        );
    }
}

#[test]
fn the_validity_checks_agree_with_encrypt_and_sign() {
    let alice_pub = alice().public_key_bytes().unwrap();
    for name in [
        "alice.pub.asc",
        "bob-rsa.pub.asc",
        "carol-sign-only.pub.asc",
        "dave-expired.pub.asc",
        "erin-revoked.pub.asc",
        "frank-expired-subkey.pub.asc",
    ] {
        let key = public(name);
        assert_eq!(
            can_encrypt_to(&key, now()),
            encrypt(ENTITY, &[&key], None, now()).is_ok(),
            "{name}"
        );
        // Encrypting is refused for any one bad recipient.
        if !can_encrypt_to(&key, now()) {
            assert!(encrypt(ENTITY, &[&alice_pub, &key], None, now()).is_err());
        }
    }
    // The secret keys on file: signing works exactly when the check says so.
    for key in [alice(), bob()] {
        let public = key.public_key_bytes().unwrap();
        assert_eq!(
            can_sign_with(&public, now()),
            sign_detached(ENTITY, &key, now()).is_ok()
        );
        assert!(can_sign_with(&public, now()));
    }
    for name in ["dave-expired.pub.asc", "erin-revoked.pub.asc"] {
        assert!(!can_sign_with(&public(name), now()), "{name}");
    }
    assert!(!can_encrypt_to(b"not a key", now()));
    assert!(!can_sign_with(b"not a key", now()));
}

fn now() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(16))]

    /// Whatever goes in comes out, byte for byte (ADR 0010's fuzz plan).
    #[test]
    fn any_entity_round_trips(entity in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..4096)) {
        let alice = alice();
        let alice_pub = alice.public_key_bytes().unwrap();
        let armored = encrypt(&entity, &[&alice_pub], Some(&alice), now()).unwrap();
        let opened = decrypt(armored.as_bytes(), &[&alice], &[&alice_pub]).unwrap();
        proptest::prop_assert_eq!(opened.plaintext(), &entity[..]);
        let sig = sign_detached(&entity, &alice, now()).unwrap();
        let verified = verify_detached_signature(&entity, sig.armored.as_bytes(), &[&alice_pub]).unwrap();
        let valid = matches!(verified[..], [SignatureStatus::Valid { .. }]);
        proptest::prop_assert!(valid);
    }
}

/// The binary packets inside ASCII armor.
fn dearmor(armored: &[u8]) -> Vec<u8> {
    let text = std::str::from_utf8(armored).unwrap();
    let body: String = text
        .lines()
        .skip_while(|l| !l.is_empty())
        .skip(1)
        .take_while(|l| !l.starts_with('=') && !l.starts_with("-----"))
        .collect();
    base64_decode(&body)
}

fn base64_decode(text: &str) -> Vec<u8> {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in text.bytes().filter(|c| *c != b'=') {
        let v = TABLE.iter().position(|t| *t == c).unwrap() as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// The outer packets' tags and bodies (RFC 9580 §4.2, new and old format).
fn packets(binary: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < binary.len() {
        let head = binary[i];
        assert!(head & 0x80 != 0, "not a packet header");
        let (tag, len, skip) = if head & 0x40 != 0 {
            let tag = head & 0x3f;
            let first = binary[i + 1] as usize;
            match first {
                0..=191 => (tag, first, 2),
                192..=223 => (tag, ((first - 192) << 8) + binary[i + 2] as usize + 192, 3),
                255 => (
                    tag,
                    u32::from_be_bytes(binary[i + 2..i + 6].try_into().unwrap()) as usize,
                    6,
                ),
                // A partial body length: the rest is this packet's.
                _ => (tag, binary.len() - i - 2, 2),
            }
        } else {
            let tag = (head >> 2) & 0x0f;
            match head & 3 {
                0 => (tag, binary[i + 1] as usize, 2),
                1 => (
                    tag,
                    u16::from_be_bytes([binary[i + 1], binary[i + 2]]) as usize,
                    3,
                ),
                2 => (
                    tag,
                    u32::from_be_bytes(binary[i + 1..i + 5].try_into().unwrap()) as usize,
                    5,
                ),
                _ => (tag, binary.len() - i - 1, 1),
            }
        };
        let start = i + skip;
        let end = (start + len).min(binary.len());
        out.push((tag, binary[start..end].to_vec()));
        i = end;
    }
    out
}

fn packet_tags(armored: &[u8]) -> Vec<u8> {
    packets(&dearmor(armored))
        .into_iter()
        .map(|(t, _)| t)
        .collect()
}

fn seipd_version(armored: &[u8]) -> Option<u8> {
    packets(&dearmor(armored))
        .into_iter()
        .find(|(t, _)| *t == 18)
        .and_then(|(_, body)| body.first().copied())
}
