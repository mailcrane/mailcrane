//! Reading messages GnuPG made (`tests/fixtures/pgp/messages/`, from
//! `make-messages.sh`) with the committed test keys (#526). Every identity is
//! on example.org.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use mailcrane_pgp::{
    decrypt, names_key, parse_keys, read_unencrypted, recipients, unlock, verify_cleartext,
    verify_detached_signature, MessageError, RecipientId, Recipients, SecretKeyMaterial,
    SignatureStatus, MAX_MESSAGE_BYTES, MAX_PLAINTEXT_BYTES, MAX_VERIFIERS,
};

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn message(name: &str) -> Vec<u8> {
    fixture(&format!("messages/{name}"))
}

fn gpg_fingerprint(who: &str) -> String {
    String::from_utf8(fixture("fingerprints.txt"))
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{who} ")).map(str::to_owned))
        .unwrap()
}

fn alice_secret() -> SecretKeyMaterial {
    let mut keys = parse_keys(&fixture("alice.sec.asc")).unwrap();
    unlock(keys.remove(0), None).unwrap()
}

fn public(name: &str) -> Vec<u8> {
    parse_keys(&fixture(name)).unwrap()[0]
        .public_key_bytes()
        .unwrap()
}

fn alice_public() -> Vec<u8> {
    public("alice.pub.asc")
}

/// The inner MIME entity every encrypted fixture holds.
fn entity() -> Vec<u8> {
    message("entity.txt")
}

#[test]
fn decrypts_to_the_entity_with_the_key_it_was_encrypted_to() {
    let alice = alice_secret();
    for name in [
        "encrypted-alice.asc",
        "encrypted-alice-uncompressed.asc",
        "encrypted-alice-zlib.asc",
    ] {
        let out = decrypt(&message(name), &[&alice], &[]).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(out.plaintext(), entity().as_slice(), "{name}");
        assert_eq!(out.decrypted_with(), gpg_fingerprint("alice"), "{name}");
        assert!(out.signatures().is_empty(), "{name}: not signed");
    }
}

#[test]
fn the_right_key_is_found_among_several() {
    let other = mailcrane_pgp::generate("Other <other@example.org>").unwrap();
    let alice = alice_secret();
    let out = decrypt(&message("encrypted-alice.asc"), &[&other, &alice], &[]).unwrap();
    assert_eq!(out.decrypted_with(), gpg_fingerprint("alice"));
}

#[test]
fn a_message_to_someone_else_is_no_key() {
    let alice = alice_secret();
    assert_eq!(
        decrypt(&message("encrypted-stranger.asc"), &[&alice], &[]).unwrap_err(),
        MessageError::NoKey
    );
    assert_eq!(
        decrypt(&message("encrypted-alice.asc"), &[], &[]).unwrap_err(),
        MessageError::NoKey
    );
}

#[test]
fn signed_then_encrypted_reports_the_signature() {
    let alice = alice_secret();
    let out = decrypt(
        &message("signed-encrypted-alice.asc"),
        &[&alice],
        &[&alice_public()],
    )
    .unwrap();
    assert_eq!(out.plaintext(), entity().as_slice());
    assert_eq!(
        out.signatures(),
        [SignatureStatus::Valid {
            fingerprint: gpg_fingerprint("alice")
        }]
    );
    // Without the signer's public key, the signature is from an unknown key
    // that names alice's fingerprint.
    let out = decrypt(&message("signed-encrypted-alice.asc"), &[&alice], &[]).unwrap();
    assert_eq!(
        out.signatures(),
        [SignatureStatus::UnknownKey {
            issuer: Some(gpg_fingerprint("alice"))
        }]
    );
}

#[test]
fn a_stranger_s_signature_is_unknown_key() {
    let alice = alice_secret();
    let out = decrypt(
        &message("signed-encrypted-stranger.asc"),
        &[&alice],
        &[&alice_public()],
    )
    .unwrap();
    assert_eq!(out.plaintext(), entity().as_slice());
    match out.signatures() {
        [SignatureStatus::UnknownKey {
            issuer: Some(issuer),
        }] => {
            assert_ne!(issuer, &gpg_fingerprint("alice"));
            assert_eq!(issuer.len(), 40, "a v4 fingerprint");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn bzip2_is_refused_as_unsupported() {
    let alice = alice_secret();
    assert!(matches!(
        decrypt(&message("encrypted-alice-bzip2.asc"), &[&alice], &[]),
        Err(MessageError::Unsupported { .. })
    ));
}

#[test]
fn a_decompression_bomb_stops_at_the_plaintext_limit() {
    // 40 MiB of zeros in about 55 KB.
    let bomb = message("encrypted-alice-bomb.asc");
    assert!(bomb.len() < 100_000);
    let alice = alice_secret();
    assert_eq!(
        decrypt(&bomb, &[&alice], &[]).unwrap_err(),
        MessageError::PlaintextTooLarge {
            max: MAX_PLAINTEXT_BYTES
        }
    );
}

#[test]
fn a_changed_ciphertext_is_never_plaintext() {
    let alice = alice_secret();
    let original = message("encrypted-alice-uncompressed.asc");
    let text = String::from_utf8(original.clone()).unwrap();
    // Flip one base64 character in each body line in turn (headers and the
    // checksum line left alone); no change may decrypt to the entity.
    let lines: Vec<&str> = text.lines().collect();
    let body: Vec<usize> = (0..lines.len())
        .filter(|&i| {
            let l = lines[i];
            !l.is_empty() && !l.starts_with("-----") && !l.starts_with('=') && !l.contains(": ")
        })
        .collect();
    assert!(!body.is_empty());
    for i in body {
        for col in [0, lines[i].len() / 2, lines[i].len().saturating_sub(1)] {
            let mut changed: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
            let mut chars: Vec<char> = changed[i].chars().collect();
            chars[col] = if chars[col] == 'A' { 'B' } else { 'A' };
            changed[i] = chars.into_iter().collect();
            let input = changed.join("\n");
            if let Ok(out) = decrypt(input.as_bytes(), &[&alice], &[]) {
                // Whatever a change does, it never yields other plaintext.
                assert_eq!(out.plaintext(), entity().as_slice(), "line {i} col {col}");
            }
        }
    }
}

#[test]
fn not_encrypted_and_malformed_input() {
    let alice = alice_secret();
    assert_eq!(
        decrypt(&message("inline-signed-alice.asc"), &[&alice], &[]).unwrap_err(),
        MessageError::Malformed
    );
    assert_eq!(
        decrypt(b"", &[&alice], &[]).unwrap_err(),
        MessageError::Malformed
    );
    assert_eq!(
        decrypt(
            b"-----BEGIN PGP MESSAGE-----\n\n!!!!\n-----END PGP MESSAGE-----\n",
            &[&alice],
            &[]
        )
        .unwrap_err(),
        MessageError::Malformed
    );
}

#[test]
fn sizes_are_checked_before_parsing() {
    let big = vec![b'A'; MAX_MESSAGE_BYTES + 1];
    let alice = alice_secret();
    assert_eq!(
        decrypt(&big, &[&alice], &[]).unwrap_err(),
        MessageError::TooLarge {
            max: MAX_MESSAGE_BYTES
        }
    );
    assert!(matches!(
        verify_detached_signature(&big, &message("entity-alice.sig.asc"), &[]),
        Err(MessageError::TooLarge { .. })
    ));
    let key = alice_public();
    let many: Vec<&[u8]> = vec![key.as_slice(); MAX_VERIFIERS + 1];
    assert_eq!(
        verify_detached_signature(&entity(), &message("entity-alice.sig.asc"), &many).unwrap_err(),
        MessageError::TooManyKeys { max: MAX_VERIFIERS }
    );
}

#[test]
fn detached_signatures_over_the_exact_bytes() {
    let alice = alice_public();
    let sig = message("entity-alice.sig.asc");
    assert_eq!(
        verify_detached_signature(&entity(), &sig, &[&alice]).unwrap(),
        [SignatureStatus::Valid {
            fingerprint: gpg_fingerprint("alice")
        }]
    );
    // One byte changed: bad, not unknown.
    let mut changed = entity();
    let last = changed.len() - 3;
    changed[last] ^= 0x20;
    assert_eq!(
        verify_detached_signature(&changed, &sig, &[&alice]).unwrap(),
        [SignatureStatus::Bad {
            fingerprint: gpg_fingerprint("alice")
        }]
    );
    // The same text with LF line ends isn't what was signed (RFC 3156 §5:
    // the signed part is checked as it came, CRLF).
    let lf: Vec<u8> = entity().into_iter().filter(|&b| b != b'\r').collect();
    assert!(matches!(
        verify_detached_signature(&lf, &sig, &[&alice]).unwrap()[..],
        [SignatureStatus::Bad { .. }]
    ));
    // The stranger's signature names a key we don't have.
    assert!(matches!(
        verify_detached_signature(&entity(), &message("entity-stranger.sig.asc"), &[&alice])
            .unwrap()[..],
        [SignatureStatus::UnknownKey { issuer: Some(_) }]
    ));
    // Binary signatures work too, and garbage is malformed.
    assert_eq!(
        verify_detached_signature(&entity(), b"not a signature", &[&alice]).unwrap_err(),
        MessageError::Malformed
    );
}

#[test]
fn inline_cleartext_signature() {
    let alice = alice_public();
    let out = verify_cleartext(&message("inline-signed-alice.asc"), &[&alice]).unwrap();
    assert!(out.text.starts_with("Hello, this text is signed inline."));
    assert_eq!(
        out.signatures,
        [SignatureStatus::Valid {
            fingerprint: gpg_fingerprint("alice")
        }]
    );
    // Text above the armor (as in a mail body) is skipped.
    let mut quoted = b"Some words before.\r\n".to_vec();
    quoted.extend(message("inline-signed-alice.asc"));
    assert!(verify_cleartext(&quoted, &[&alice]).is_ok());
    // A changed line is a bad signature.
    let changed = String::from_utf8(message("inline-signed-alice.asc"))
        .unwrap()
        .replace("Second line.", "Second line!");
    assert!(matches!(
        verify_cleartext(changed.as_bytes(), &[&alice])
            .unwrap()
            .signatures[..],
        [SignatureStatus::Bad { .. }]
    ));
}

#[test]
fn debug_never_prints_the_plaintext() {
    let alice = alice_secret();
    let out = decrypt(&message("encrypted-alice.asc"), &[&alice], &[]).unwrap();
    let debug = format!("{out:?}");
    assert!(!debug.contains("secret example"), "{debug}");
    assert!(debug.contains("plaintext_len"));
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(256))]

    /// Hostile bytes, bare or inside armor, are an error or a result, never a
    /// panic (AGENTS.md §3).
    #[test]
    fn arbitrary_input_never_panics(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..2048)) {
        let alice = alice_secret();
        let key = alice_public();
        let _ = decrypt(&bytes, &[&alice], &[&key]);
        let _ = verify_detached_signature(&entity(), &bytes, &[&key]);
        let _ = verify_cleartext(&bytes, &[&key]);
        let mut armored = b"-----BEGIN PGP MESSAGE-----\n\n".to_vec();
        armored.extend(bytes.iter().map(|b| b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"[usize::from(*b) % 64]));
        armored.extend(b"\n-----END PGP MESSAGE-----\n");
        let _ = decrypt(&armored, &[&alice], &[&key]);
    }

    /// Any one-byte change to a signed-and-encrypted message never yields
    /// different plaintext reported as validly signed.
    #[test]
    fn a_flipped_byte_never_passes_as_valid(at in 0usize..4096, bit in 0u8..8) {
        let armored = message("signed-encrypted-alice.asc");
        let binary = dearmor(&armored);
        let at = at % binary.len();
        let mut changed = binary.clone();
        changed[at] ^= 1 << bit;
        let alice = alice_secret();
        if let Ok(out) = decrypt(&changed, &[&alice], &[&alice_public()]) {
            let valid = out.signatures().iter().any(|s| matches!(s, SignatureStatus::Valid { .. }));
            proptest::prop_assert!(!valid || out.plaintext() == entity().as_slice());
        }
    }
}

/// The binary packets inside an armored message.
fn dearmor(armored: &[u8]) -> Vec<u8> {
    use std::io::Read;
    let mut out = Vec::new();
    pgp::armor::Dearmor::new(std::io::Cursor::new(armored))
        .read_to_end(&mut out)
        .unwrap();
    out
}

// #898 review: signatures that verify but mustn't show as Valid, and inputs
// that must read.

fn statuses(sig: &str, keys: &[&[u8]]) -> Vec<SignatureStatus> {
    verify_detached_signature(&entity(), &message(sig), keys).unwrap()
}

#[test]
fn someone_elses_signing_subkey_bound_without_a_back_signature_doesnt_sign_for_the_binder() {
    // mallory's key binds grace's signing subkey as authenticate-only, so
    // there's no back-signature. Grace's signature must not show as mallory's.
    let mallory = public("messages/mallory-binds-grace.pub.asc");
    let got = statuses("entity-grace.sig.asc", &[&mallory]);
    assert!(
        matches!(got[..], [SignatureStatus::UnknownKey { .. }]),
        "{got:?}"
    );
    // With grace's own key, her subkey (back-signed) signs for her.
    let grace = public("messages/grace.pub.asc");
    let got = statuses("entity-grace.sig.asc", &[&grace]);
    assert!(
        matches!(got[..], [SignatureStatus::Valid { .. }]),
        "{got:?}"
    );
}

#[test]
fn a_signature_by_a_revoked_subkey_is_revoked() {
    let grace = public("messages/grace-revoked-subkey.pub.asc");
    let got = statuses("entity-grace.sig.asc", &[&grace]);
    assert!(
        matches!(got[..], [SignatureStatus::RevokedKey { .. }]),
        "{got:?}"
    );
}

#[test]
fn a_sha1_signature_that_verifies_is_a_weak_hash_not_valid() {
    // RSA verifies SHA-1, so this one verifies, and it still isn't valid.
    let bob = public("bob-rsa.pub.asc");
    assert_eq!(
        statuses("entity-bob-sha1.sig.asc", &[&bob]),
        vec![SignatureStatus::WeakHash {
            fingerprint: gpg_fingerprint("bob")
        }]
    );
}

#[test]
fn a_sha1_signature_over_other_text_is_bad_not_attributed() {
    // #898 review: a weak signature that doesn't verify proves nothing about
    // the key it names, so it's Bad, never WeakHash with that fingerprint.
    let bob = public("bob-rsa.pub.asc");
    let mut altered = entity();
    altered.extend_from_slice(
        b"one more line
",
    );
    let got =
        verify_detached_signature(&altered, &message("entity-bob-sha1.sig.asc"), &[&bob]).unwrap();
    assert_eq!(
        got,
        vec![SignatureStatus::Bad {
            fingerprint: gpg_fingerprint("bob")
        }]
    );
    // An Ed25519 SHA-1 signature, which rPGP won't verify, isn't valid either.
    let alice = alice_public();
    let got = statuses("entity-alice-sha1.sig.asc", &[&alice]);
    assert!(
        !matches!(got[..], [SignatureStatus::Valid { .. }]),
        "{got:?}"
    );
}

#[test]
fn an_expired_signature_is_expired_not_valid() {
    // Made at 04:00 on 29 Nov 2026 with a one-hour expiry.
    let alice = alice_public();
    assert_eq!(
        statuses("entity-alice-expired-sig.sig.asc", &[&alice]),
        vec![SignatureStatus::Expired {
            fingerprint: gpg_fingerprint("alice")
        }]
    );
}

#[test]
fn inline_signed_text_comes_back_dash_unescaped() {
    let alice = alice_public();
    let got = verify_cleartext(&message("inline-signed-dashes.asc"), &[&alice]).unwrap();
    assert!(
        matches!(got.signatures[..], [SignatureStatus::Valid { .. }]),
        "{:?}",
        got.signatures
    );
    assert!(!got.text.contains("- --"), "{:?}", got.text);
    assert!(!got.text.contains("- -----"), "{:?}", got.text);
    assert!(got.text.contains("-----BEGIN not armor"), "{:?}", got.text);
    assert!(got.text.contains("From the list"), "{:?}", got.text);
}

#[test]
fn a_footer_after_the_signature_doesnt_stop_the_check() {
    let mut body = message("inline-signed-alice.asc");
    body.extend_from_slice(b"_______________\r\nlist@example.org\r\n");
    let alice = alice_public();
    let got = verify_cleartext(&body, &[&alice]).unwrap();
    assert!(
        matches!(got.signatures[..], [SignatureStatus::Valid { .. }]),
        "{:?}",
        got.signatures
    );
    assert!(!got.text.contains("list@example.org"));
}

#[test]
fn gnupg_ocb_is_unsupported_not_damaged() {
    let alice = alice_secret();
    let err = decrypt(&message("encrypted-alice-ocb.asc"), &[&alice], &[]).unwrap_err();
    assert_eq!(
        err,
        MessageError::Unsupported {
            what: "GnuPG's OCB encryption"
        }
    );
}

#[test]
fn a_verifier_key_that_doesnt_parse_is_skipped() {
    let alice = alice_public();
    let got = statuses("entity-alice.sig.asc", &[b"not a key", &alice]);
    assert!(
        matches!(got[..], [SignatureStatus::Valid { .. }]),
        "{got:?}"
    );
}

fn heidi_secret() -> SecretKeyMaterial {
    let mut keys = parse_keys(&message("heidi.sec.asc")).unwrap();
    unlock(keys.remove(0), None).unwrap()
}

#[test]
fn a_password_only_message_is_refused_before_any_key_is_tried() {
    // #1429: one SKESK and no PKESK (make-passphrase.sh). No secret key can
    // open it, with or without keys given.
    let only = message("symmetric-only.asc");
    let alice = alice_secret();
    for keys in [&[][..], &[&alice][..]] {
        assert_eq!(
            decrypt(&only, keys, &[]).unwrap_err(),
            MessageError::PassphraseOnly
        );
    }
    assert_eq!(recipients(&only).unwrap_err(), MessageError::PassphraseOnly);
}

#[test]
fn a_password_and_a_key_still_opens_with_the_key() {
    // #1429: a SKESK beside alice's PKESK isn't password-only.
    let both = message("symmetric-and-alice.asc");
    let out = decrypt(&both, &[&alice_secret()], &[]).unwrap();
    assert!(out
        .plaintext()
        .windows(b"password only".len())
        .any(|w| w == b"password only"));
    assert_eq!(decrypt(&both, &[], &[]).unwrap_err(), MessageError::NoKey);
    let found = recipients(&both).unwrap();
    assert_eq!(
        found.ids,
        vec![RecipientId::KeyId("34431318B89C8E5A".into())]
    );
}

#[test]
fn recipients_are_the_key_ids_gnupg_wrote() {
    // #1433: make-recipients.sh's `gpg --list-packets` output.
    let cases: [(&str, &[&str], bool); 4] = [
        ("to-alice-subkey.asc", &["34431318B89C8E5A"], false),
        ("to-alice-anonymous.asc", &[], true),
        (
            "to-alice-and-heidi.asc",
            &["34431318B89C8E5A", "8D0E1A129E543D9C"],
            false,
        ),
        ("to-ivan-expired-subkey.asc", &["D14CCE83900CD33A"], false),
    ];
    for (name, ids, anonymous) in cases {
        let found = recipients(&message(name)).unwrap();
        let want: Vec<_> = ids
            .iter()
            .map(|id| RecipientId::KeyId((*id).to_owned()))
            .collect();
        assert_eq!(found.ids, want, "{name}");
        assert_eq!(found.anonymous, anonymous, "{name}");
    }
}

#[test]
fn a_key_is_named_only_by_its_own_decryption_key() {
    // #1433: alice's encryption subkey is named; heidi's isn't, and alice's
    // primary key id (a signing key) never matches.
    let alice = alice_secret();
    let heidi = heidi_secret();
    let to_alice = recipients(&message("to-alice-subkey.asc")).unwrap();
    assert!(names_key(&to_alice, alice.info()));
    assert!(!names_key(&to_alice, heidi.info()));
    let both = recipients(&message("to-alice-and-heidi.asc")).unwrap();
    assert!(names_key(&both, alice.info()) && names_key(&both, heidi.info()));
    let primary = Recipients {
        ids: vec![RecipientId::KeyId("0392472B7828E123".into())],
        anonymous: false,
    };
    assert!(!names_key(&primary, alice.info()));
    // Lower case still matches; a key id given as a fingerprint never does.
    let lower = Recipients {
        ids: vec![RecipientId::KeyId("34431318b89c8e5a".into())],
        anonymous: false,
    };
    assert!(names_key(&lower, alice.info()));
    let as_fingerprint = Recipients {
        ids: vec![RecipientId::Fingerprint("34431318B89C8E5A".into())],
        anonymous: false,
    };
    assert!(!names_key(&as_fingerprint, alice.info()));
}

#[test]
fn the_recipients_of_an_unencrypted_message_are_an_error() {
    // A signature alone is an OpenPGP message, but not an encrypted one.
    assert!(recipients(&message("entity-alice.sig.asc")).is_err());
    assert!(recipients(b"not OpenPGP at all").is_err());
}

// #1428: a PGP MESSAGE block that isn't encrypted is read without decrypting.

/// The armored block in an inline fixture's body.
fn inline_block(name: &str) -> Vec<u8> {
    let eml = fixture(name);
    let at = eml
        .windows(b"-----BEGIN PGP MESSAGE-----".len())
        .position(|w| w == b"-----BEGIN PGP MESSAGE-----")
        .unwrap();
    eml[at..].to_vec()
}

/// A binary message holding `data` as its literal, as rPGP writes it: signed by alice (one-pass,
/// RFC 9580 §10.3) when `sign` is true, and compressed with zlib when `zlib` is true.
fn built(data: &[u8], sign: bool, zlib: bool) -> Vec<u8> {
    use pgp::composed::{Deserializable, MessageBuilder, SignedSecretKey};
    use pgp::crypto::hash::HashAlgorithm;
    use pgp::types::{CompressionAlgorithm, Password};
    let (key, _) =
        SignedSecretKey::from_armor_single(std::io::Cursor::new(fixture("alice.sec.asc"))).unwrap();
    let mut builder = MessageBuilder::from_bytes("", data.to_vec());
    if sign {
        builder.sign(&key.primary_key, Password::empty(), HashAlgorithm::Sha256);
    }
    if zlib {
        builder.compression(CompressionAlgorithm::ZLIB);
    }
    builder.to_vec(rand::rngs::OsRng).unwrap()
}

#[test]
fn a_stored_block_reads_as_its_text_with_no_signature() {
    let read = read_unencrypted(&message("stored.asc"), &[]).unwrap();
    assert_eq!(read.plaintext(), message("stored.txt").as_slice());
    assert!(read.signatures().is_empty());
    assert!(!read.is_signed());
    // With keys to check against, there's still nothing to check.
    let read = read_unencrypted(&message("stored.asc"), &[&alice_public()]).unwrap();
    assert!(read.signatures().is_empty());
}

#[test]
fn a_signed_block_reads_as_its_text_with_its_signature_checked() {
    let block = inline_block("inline-signed-only.eml");
    let read = read_unencrypted(&block, &[&alice_public()]).unwrap();
    // The literal `gpg --decrypt` prints (make-inline-unencrypted.sh).
    assert_eq!(read.plaintext(), b"Signed, not encrypted, by Alice.\n");
    assert!(read.is_signed());
    assert_eq!(
        read.signatures(),
        [SignatureStatus::Valid {
            fingerprint: gpg_fingerprint("alice"),
        }]
    );
    let read = read_unencrypted(&block, &[]).unwrap();
    assert!(
        matches!(read.signatures(), [SignatureStatus::UnknownKey { .. }]),
        "{read:?}"
    );
}

#[test]
fn an_encrypted_message_is_never_read_as_unencrypted() {
    for name in [
        "encrypted-alice.asc",
        "symmetric-only.asc",
        "encrypted-alice-ocb.asc",
    ] {
        assert!(
            matches!(
                read_unencrypted(&message(name), &[&alice_public()]),
                Err(MessageError::Unsupported { .. })
            ),
            "{name}"
        );
    }
}

#[test]
fn unencrypted_input_has_the_same_limits_as_decryption() {
    // Over the plaintext limit, compressed small: an error, not the text.
    let bomb = built(&vec![0u8; MAX_PLAINTEXT_BYTES + 1], false, true);
    assert!(bomb.len() < 1_000_000);
    assert_eq!(
        read_unencrypted(&bomb, &[]).unwrap_err(),
        MessageError::PlaintextTooLarge {
            max: MAX_PLAINTEXT_BYTES
        }
    );
    let too_big = vec![b'a'; MAX_MESSAGE_BYTES + 1];
    assert!(matches!(
        read_unencrypted(&too_big, &[]),
        Err(MessageError::TooLarge { .. })
    ));
    let many = vec![alice_public(); MAX_VERIFIERS + 1];
    let many: Vec<&[u8]> = many.iter().map(Vec::as_slice).collect();
    assert!(matches!(
        read_unencrypted(&message("stored.asc"), &many),
        Err(MessageError::TooManyKeys { .. })
    ));
    assert_eq!(
        read_unencrypted(b"not OpenPGP at all", &[]).unwrap_err(),
        MessageError::Malformed
    );
}

#[test]
fn literal_data_that_isnt_utf8_comes_back_as_it_is() {
    let bytes = [0xff, 0xfe, 0x00, b'a', 0xc3];
    for (sign, zlib) in [(false, false), (true, false), (true, true)] {
        let read = read_unencrypted(&built(&bytes, sign, zlib), &[&alice_public()]).unwrap();
        assert_eq!(read.plaintext(), bytes, "sign {sign}, zlib {zlib}");
        assert_eq!(read.signatures().len(), usize::from(sign));
    }
}

#[test]
fn a_changed_byte_in_signed_literal_data_is_never_valid() {
    let text = b"Signed by alice, every byte of it.";
    let message = built(text, true, false);
    let read = read_unencrypted(&message, &[&alice_public()]).unwrap();
    assert!(matches!(read.signatures(), [SignatureStatus::Valid { .. }]));
    let at = message.windows(text.len()).position(|w| w == text).unwrap();
    let mut changed = message.clone();
    changed[at] ^= 1;
    let read = read_unencrypted(&changed, &[&alice_public()]).unwrap();
    assert!(
        matches!(read.signatures(), [SignatureStatus::Bad { .. }]),
        "{read:?}"
    );
    // Any one changed byte: never valid over other text than was signed.
    for at in 0..message.len() {
        let mut changed = message.clone();
        changed[at] ^= 0x41;
        if let Ok(read) = read_unencrypted(&changed, &[&alice_public()]) {
            let valid = read
                .signatures()
                .iter()
                .any(|s| matches!(s, SignatureStatus::Valid { .. }));
            assert!(!valid || read.plaintext() == text, "byte {at}");
        }
    }
}

#[test]
fn a_signature_before_its_literal_is_read_and_never_valid_over_other_text() {
    // The old form (RFC 9580 §10.3): a signature packet, then the literal, no one-pass packet.
    let old_style = |data: &[u8]| {
        let mut bytes = dearmor(&message("entity-alice.sig.asc"));
        bytes.extend(built(data, false, false));
        read_unencrypted(&bytes, &[&alice_public()]).expect("the old form reads")
    };
    let read = old_style(&entity());
    assert_eq!(read.plaintext(), entity().as_slice());
    assert!(read.is_signed(), "{read:?}");
    // The same signature over other text.
    let read = old_style(b"Not what alice signed.");
    assert!(read.is_signed(), "{read:?}");
    assert!(
        !read
            .signatures()
            .iter()
            .any(|s| matches!(s, SignatureStatus::Valid { .. })),
        "{read:?}"
    );
}

#[test]
fn debug_never_prints_unencrypted_text() {
    let read = read_unencrypted(&message("stored.asc"), &[]).unwrap();
    let shown = format!("{read:?}");
    assert!(!shown.contains("stored"), "{shown}");
    assert!(shown.contains("plaintext_len"), "{shown}");
}
