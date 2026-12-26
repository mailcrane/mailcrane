//! Finding the OpenPGP structure of GnuPG-made messages
//! (`tests/fixtures/pgp/*.eml`, from `make-mime.sh`), and checking that what
//! it finds is exactly what was encrypted or signed: each part goes through
//! mailcrane-pgp with the committed test keys (#526). Every identity is on
//! example.org. `tests/fixtures/pgp/README.md` lists what each fixture gives.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use mailcrane_mime::protected::{
    protection, protocol_part_ids, Coverage, Inline, InlineKind, Protection, ProtectionError,
    Signed, SmimeCms,
};
use mailcrane_pgp::{
    decrypt, parse_keys, unlock, verify_cleartext, verify_detached_signature, MessageError,
    SecretKeyMaterial, SignatureStatus,
};
use proptest::prelude::*;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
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

fn fingerprint(name: &str) -> String {
    parse_keys(&fixture(name)).unwrap()[0]
        .info()
        .fingerprint
        .clone()
}

fn found(name: &str) -> Protection {
    protection(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn ciphertext(name: &str) -> Vec<u8> {
    match found(name) {
        Protection::Encrypted(e) => e.ciphertext,
        other => panic!("{name}: {other:?}"),
    }
}

fn signed(name: &str) -> Signed {
    match found(name) {
        Protection::Signed(s) => s,
        other => panic!("{name}: {other:?}"),
    }
}

fn inline(name: &str) -> Inline {
    match found(name) {
        Protection::Inline(i) => i,
        other => panic!("{name}: {other:?}"),
    }
}

/// The status of each signature in `s`, checked against alice's key only.
fn check(s: &Signed) -> Vec<SignatureStatus> {
    let alice = public("alice.pub.asc");
    verify_detached_signature(&s.signed, &s.signature, &[&alice]).unwrap()
}

fn valid_by(fpr: &str) -> SignatureStatus {
    SignatureStatus::Valid {
        fingerprint: fpr.to_owned(),
    }
}

enum Want {
    None,
    Encrypted,
    Signed(Coverage),
    Inline(InlineKind, Coverage),
    Malformed,
}

/// Each fixture and the structure the README lists for it.
fn table() -> Vec<(&'static str, Want)> {
    use Coverage::{Partial, Whole};
    vec![
        ("encrypted.eml", Want::Encrypted),
        ("encrypted-html-cid.eml", Want::Encrypted),
        ("encrypted-html-view.eml", Want::Encrypted),
        ("encrypted-other-key.eml", Want::Encrypted),
        ("encrypted-bomb.eml", Want::Encrypted),
        ("encrypted-no-mdc.eml", Want::Encrypted),
        ("signed-encrypted-combined.eml", Want::Encrypted),
        ("signed-then-encrypted.eml", Want::Encrypted),
        ("encrypted-in-mixed-sole.eml", Want::Encrypted),
        // The decryption-oracle rule: not the message's own encryption.
        ("encrypted-in-mixed-efail.eml", Want::None),
        ("forwarded-ciphertext.eml", Want::None),
        ("encrypted-bad-version.eml", Want::Malformed),
        ("encrypted-swapped.eml", Want::Malformed),
        ("signed.eml", Want::Signed(Whole)),
        ("signed-by-impostor.eml", Want::Signed(Whole)),
        ("signed-lf.eml", Want::Signed(Whole)),
        ("signed-trailing-space.eml", Want::Signed(Whole)),
        ("signed-trailing-space-stripped.eml", Want::Signed(Whole)),
        ("signed-micalg-mismatch.eml", Want::Signed(Whole)),
        ("signed-changed.eml", Want::Signed(Whole)),
        ("signed-with-footer.eml", Want::Signed(Partial)),
        // Forged structure: no signature status at all, never a valid one.
        ("signed-wrong-protocol.eml", Want::None),
        ("signed-no-signature.eml", Want::None),
        (
            "inline-encrypted.eml",
            Want::Inline(InlineKind::Encrypted, Whole),
        ),
        // Text around it: not the message's own encryption either.
        ("inline-encrypted-partial.eml", Want::None),
        // An armored block in an HTML part of a `multipart/related` (#1726): only a
        // `text/plain` root is looked at, so it is never opened.
        ("inline-encrypted-html-related.eml", Want::None),
        ("inline-signed.eml", Want::Inline(InlineKind::Signed, Whole)),
        (
            "inline-signed-partial.eml",
            Want::Inline(InlineKind::Signed, Partial),
        ),
        // #1310 review: a quoted encrypted block, or a cut-off BEGIN, before
        // a signed block doesn't hide it or join it.
        (
            "inline-quoted-then-signed.eml",
            Want::Inline(InlineKind::Signed, Partial),
        ),
        (
            "inline-cut-off-then-signed.eml",
            Want::Inline(InlineKind::Signed, Partial),
        ),
        (
            "inline-bom-encrypted.eml",
            Want::Inline(InlineKind::Encrypted, Whole),
        ),
        // Layers (#526 self-review): what's inside is open_protected's to judge.
        ("encrypted-in-signed-encrypted.eml", Want::Encrypted),
        ("partial-signed-in-encrypted.eml", Want::Encrypted),
        ("combined-around-unknown-signed.eml", Want::Encrypted),
        // Only signed, or only stored, but a PGP MESSAGE block all the same.
        (
            "inline-signed-only.eml",
            Want::Inline(InlineKind::Encrypted, Whole),
        ),
        (
            "inline-stored-only.eml",
            Want::Inline(InlineKind::Encrypted, Whole),
        ),
    ]
}

#[test]
fn each_fixture_has_the_structure_the_readme_lists() {
    for (name, want) in table() {
        let got = protection(&fixture(name));
        let ok = match (&want, &got) {
            (Want::None, Ok(Protection::None))
            | (Want::Encrypted, Ok(Protection::Encrypted(_)))
            | (Want::Malformed, Err(ProtectionError::Malformed)) => true,
            (Want::Signed(c), Ok(Protection::Signed(s))) => s.coverage == *c,
            (Want::Inline(k, c), Ok(Protection::Inline(i))) => i.kind == *k && i.coverage == *c,
            _ => false,
        };
        assert!(ok, "{name}: got {got:?}");
    }
}

#[test]
fn every_eml_fixture_is_in_the_table() {
    let dir = format!("{}/../../../tests/fixtures/pgp", env!("CARGO_MANIFEST_DIR"));
    let rows: Vec<&str> = table().into_iter().map(|(name, _)| name).collect();
    for entry in std::fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if name.ends_with(".eml") && !name.ends_with(".inner.eml") {
            assert!(
                rows.contains(&name.as_str()),
                "{name} has no row in the table"
            );
        }
    }
}

#[test]
fn a_message_that_isnt_pgp_has_no_protection() {
    let plain = b"From: a@example.org\r\nSubject: hi\r\n\r\nJust text.\r\n";
    assert_eq!(protection(plain).unwrap(), Protection::None);
    let html = b"Content-Type: text/html\r\n\r\n-----BEGIN PGP MESSAGE-----\r\nx\r\n-----END PGP MESSAGE-----\r\n";
    assert_eq!(
        protection(html).unwrap(),
        Protection::None,
        "inline is text/plain only"
    );
}

#[test]
fn an_inline_block_keeps_the_bytes_of_its_charset() {
    // A cleartext signature covers the bytes as sent: converting Latin-1
    // to UTF-8 would turn a genuine signature bad.
    let raw = b"Content-Type: text/plain; charset=iso-8859-1\r\n\r\n-----BEGIN PGP SIGNED MESSAGE-----\r\nHash: SHA256\r\n\r\nGr\xfc\xdfe\r\n-----BEGIN PGP SIGNATURE-----\r\n\r\nsig\r\n-----END PGP SIGNATURE-----\r\n";
    let Protection::Inline(found) = protection(raw).unwrap() else {
        panic!("no inline block");
    };
    assert!(found.armored.windows(4).any(|w| w == b"Gr\xfc\xdf"));
}

/// The test oracle: each encrypted fixture decrypts to the entity it was made
/// from, byte for byte.
#[test]
fn the_ciphertext_decrypts_to_the_committed_entity() {
    let alice = alice_secret();
    for (eml, inner) in [
        ("encrypted.eml", "encrypted.inner.eml"),
        ("encrypted-html-cid.eml", "encrypted-html-cid.inner.eml"),
        ("encrypted-html-view.eml", "encrypted-html-view.inner.eml"),
        ("encrypted-in-mixed-sole.eml", "encrypted.inner.eml"),
        (
            "signed-encrypted-combined.eml",
            "signed-encrypted-combined.inner.eml",
        ),
        (
            "signed-then-encrypted.eml",
            "signed-then-encrypted.inner.eml",
        ),
        (
            "encrypted-in-signed-encrypted.eml",
            "encrypted-in-signed-encrypted.inner.eml",
        ),
        (
            "partial-signed-in-encrypted.eml",
            "partial-signed-in-encrypted.inner.eml",
        ),
        (
            "combined-around-unknown-signed.eml",
            "combined-around-unknown-signed.inner.eml",
        ),
    ] {
        let decrypted =
            decrypt(&ciphertext(eml), &[&alice], &[]).unwrap_or_else(|e| panic!("{eml}: {e}"));
        assert_eq!(decrypted.plaintext(), fixture(inner), "{eml}");
    }
    for name in ["inline-encrypted.eml", "inline-bom-encrypted.eml"] {
        let decrypted = decrypt(&inline(name).armored, &[&alice], &[])
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            decrypted.plaintext(),
            fixture("inline-encrypted.inner.txt"),
            "{name}"
        );
    }
}

#[test]
fn ciphertext_that_wont_open_says_why() {
    let alice = alice_secret();
    let fails = |name| decrypt(&ciphertext(name), &[&alice], &[]).unwrap_err();
    assert_eq!(fails("encrypted-other-key.eml"), MessageError::NoKey);
    assert!(matches!(
        fails("encrypted-bomb.eml"),
        MessageError::PlaintextTooLarge { .. }
    ));
    // EFAIL's malleable kind (no MDC) is refused, never shown.
    assert_eq!(fails("encrypted-no-mdc.eml"), MessageError::Integrity);
}

#[test]
fn signed_then_encrypted_holds_a_valid_multipart_signed() {
    let alice = alice_secret();
    let decrypted = decrypt(&ciphertext("signed-then-encrypted.eml"), &[&alice], &[]).unwrap();
    let Protection::Signed(inner) = protection(decrypted.plaintext()).unwrap() else {
        panic!("not signed inside");
    };
    assert_eq!(inner.coverage, Coverage::Whole);
    assert_eq!(check(&inner), [valid_by(&fingerprint("alice.pub.asc"))]);
}

#[test]
fn combined_sign_and_encrypt_is_valid() {
    let alice = alice_secret();
    let alice_pub = public("alice.pub.asc");
    let decrypted = decrypt(
        &ciphertext("signed-encrypted-combined.eml"),
        &[&alice],
        &[&alice_pub],
    )
    .unwrap();
    assert_eq!(
        decrypted.signatures(),
        [valid_by(&fingerprint("alice.pub.asc"))]
    );
}

/// The signed bytes are the transmitted entity, headers included and the
/// boundary's CRLF left out (RFC 1847 §2.1): GnuPG's signature over the entity
/// file verifies over them.
#[test]
fn the_signed_bytes_are_what_was_signed() {
    let alice = fingerprint("alice.pub.asc");
    let s = signed("signed.eml");
    assert!(s.signed.starts_with(b"Content-Type: text/plain"));
    assert!(s.signed.ends_with(b"Second line."));
    assert_eq!(check(&s), [valid_by(&alice)]);
    assert_eq!(check(&signed("signed-with-footer.eml")), [valid_by(&alice)]);
    assert_eq!(
        check(&signed("signed-trailing-space.eml")),
        [valid_by(&alice)]
    );
}

/// Spec tricky input 1: LF line ends in the stored copy are put back to CRLF,
/// the form it was signed in, so it verifies. Trailing whitespace isn't put
/// back: stripped in transit, the signature fails (RFC 3156 §3 tells senders
/// to protect it with quoted-printable for that reason).
#[test]
fn line_ends_are_canonical_and_trailing_whitespace_counts() {
    let alice = fingerprint("alice.pub.asc");
    assert_eq!(check(&signed("signed-lf.eml")), [valid_by(&alice)]);
    assert_eq!(
        check(&signed("signed-trailing-space-stripped.eml")),
        [SignatureStatus::Bad { fingerprint: alice }]
    );
}

/// Spec tricky input 2: the signature's own hash wins; a `micalg` that
/// disagrees is ignored (it isn't signed), and reported as found.
#[test]
fn a_micalg_that_disagrees_is_ignored() {
    let s = signed("signed-micalg-mismatch.eml");
    assert_eq!(s.micalg.as_deref(), Some("pgp-sha1"));
    assert_eq!(check(&s), [valid_by(&fingerprint("alice.pub.asc"))]);
    assert_eq!(signed("signed.eml").micalg.as_deref(), Some("pgp-sha256"));
}

#[test]
fn a_changed_byte_makes_it_bad() {
    assert_eq!(
        check(&signed("signed-changed.eml")),
        [SignatureStatus::Bad {
            fingerprint: fingerprint("alice.pub.asc")
        }]
    );
}

/// The spec amendment's impostor: a key the attacker made with alice's
/// address. Against alice's key on file it's unknown; it verifies only with
/// its own key, whose fingerprint isn't alice's (core turns that into
/// `NotOnFileForSender`).
#[test]
fn a_self_made_key_with_the_senders_address_isnt_the_sender() {
    let s = signed("signed-by-impostor.eml");
    assert!(matches!(
        check(&s)[..],
        [SignatureStatus::UnknownKey { .. }]
    ));
    let mallory = public("mallory-claims-alice.pub.asc");
    let statuses = verify_detached_signature(&s.signed, &s.signature, &[&mallory]).unwrap();
    let impostor = fingerprint("mallory-claims-alice.pub.asc");
    assert_ne!(impostor, fingerprint("alice.pub.asc"));
    assert_eq!(statuses, [valid_by(&impostor)]);
}

/// Spec tricky input 4: the block is found with the text around it marked
/// Partial, and only the block is checked; dash-escaped lines verify.
#[test]
fn inline_signed_text_verifies_and_the_outside_isnt_part_of_it() {
    let alice = public("alice.pub.asc");
    let fpr = fingerprint("alice.pub.asc");
    for name in [
        "inline-signed.eml",
        "inline-signed-partial.eml",
        "inline-quoted-then-signed.eml",
        "inline-cut-off-then-signed.eml",
    ] {
        let block = inline(name);
        assert!(block
            .armored
            .starts_with(b"-----BEGIN PGP SIGNED MESSAGE-----"));
        assert!(block.armored.ends_with(b"-----END PGP SIGNATURE-----\n"));
        let verified = verify_cleartext(&block.armored, &[&alice]).unwrap();
        assert_eq!(verified.signatures, [valid_by(&fpr)], "{name}");
        assert_eq!(
            verified.text.replace("\r\n", "\n"),
            "Signed inline by Alice.\n- not a list\n-----BEGIN not armor\n"
        );
        assert!(!verified.text.contains("Unsigned"));
    }
}

#[test]
fn debug_prints_no_content() {
    for name in ["encrypted.eml", "signed.eml", "inline-signed.eml"] {
        let shown = format!("{:?}", found(name));
        assert!(!shown.contains("PGP"), "{name}: {shown}");
        assert!(!shown.contains("Alice"), "{name}: {shown}");
    }
}

fn eml_fixtures() -> Vec<Vec<u8>> {
    [
        "encrypted.eml",
        "encrypted-in-mixed-sole.eml",
        "signed.eml",
        "signed-with-footer.eml",
        "inline-signed-partial.eml",
        "inline-encrypted.eml",
    ]
    .into_iter()
    .map(fixture)
    .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// No input makes it panic.
    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..4096)) {
        let _ = protection(&bytes);
    }

    /// Nor does any fixture with bytes changed, cut short or put in.
    #[test]
    fn mutated_fixtures_never_panic(
        which in 0usize..6,
        edits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 1..16),
    ) {
        let mut bytes = eml_fixtures().swap_remove(which);
        for (at, b, op) in edits {
            if bytes.is_empty() {
                break;
            }
            let i = at.index(bytes.len());
            match op {
                0 => bytes[i] = b,
                1 => { bytes.remove(i); }
                _ => bytes.insert(i, b),
            }
        }
        let _ = protection(&bytes);
    }
}

/// #1427: the protocol parts PGP/MIME adds, by the part ids `parse_message` gives its
/// attachments, listed by hand from each fixture's structure.
#[test]
fn protocol_parts_are_found_by_part_id() {
    for (name, expected) in [
        // multipart/encrypted (0): the control part (1) and the ciphertext (2).
        ("encrypted.eml", &["1", "2"][..]),
        ("encrypted-swapped.eml", &["1", "2"]),
        ("encrypted-bad-version.eml", &["1", "2"]),
        ("signed-encrypted-combined.eml", &["1", "2"]),
        // multipart/signed (0): the signed text (1), the signature (2).
        ("signed.eml", &["2"]),
        // multipart/mixed (0) around multipart/encrypted (1) and its two children (2, 3).
        ("encrypted-in-mixed-sole.eml", &["2", "3"]),
        // An attached message's own encryption is the attached file's business.
        ("forwarded-ciphertext.eml", &[]),
    ] {
        let mut ids = protocol_part_ids(&fixture(name));
        ids.sort();
        assert_eq!(ids, expected, "{name}");
    }
    // The text around EFAIL's ciphertext stays: only the encryption's two parts are protocol.
    let efail = protocol_part_ids(&fixture("encrypted-in-mixed-efail.eml"));
    assert_eq!(efail.len(), 2, "{efail:?}");
    assert!(protocol_part_ids(b"not a message").is_empty());
}

/// Content types and parameter values are case-insensitive (RFC 2045 §5.1).
#[test]
fn an_upper_case_protocol_is_still_found() {
    let raw = String::from_utf8(fixture("encrypted.eml"))
        .unwrap()
        .replacen(
            "multipart/encrypted; protocol=\"application/pgp-encrypted\"",
            "Multipart/Encrypted; protocol=\"Application/PGP-Encrypted\"",
            1,
        );
    assert!(raw.contains("Application/PGP-Encrypted"));
    assert_eq!(protocol_part_ids(raw.as_bytes()), ["1", "2"]);
}

/// A part that only looks like one: no protocol parameter, or another one.
#[test]
fn a_multipart_without_the_pgp_protocol_has_no_protocol_parts() {
    let raw = String::from_utf8(fixture("encrypted.eml")).unwrap();
    for protocol in ["", "; protocol=\"application/pkcs7-mime\""] {
        let changed = raw.replacen("; protocol=\"application/pgp-encrypted\"", protocol, 1);
        assert_ne!(changed, raw);
        assert!(
            protocol_part_ids(changed.as_bytes()).is_empty(),
            "{protocol:?}"
        );
    }
}

/// A third child isn't RFC 3156 §4's: it stays a file (#1427 self-review).
#[test]
fn a_third_child_of_multipart_encrypted_is_not_a_protocol_part() {
    let raw = String::from_utf8(fixture("encrypted.eml")).unwrap();
    let close = "--enc-b1--";
    assert!(raw.contains(close));
    let changed = raw.replacen(
        close,
        "--enc-b1\r\nContent-Type: application/pdf\r\n\
         Content-Disposition: attachment; filename=\"invoice.pdf\"\r\n\r\n%PDF-1.4\r\n--enc-b1--",
        1,
    );
    assert_eq!(protocol_part_ids(changed.as_bytes()), ["1", "2"]);
}

// S/MIME structure (#667, RFC 8551). Built by hand: the fixtures that are opened with keys live in
// `tests/fixtures/smime/messages/`, and mailcrane-core's `tests/smime_open.rs` opens them.

const SMIME_SIGNED: &[u8] = b"From: a@example.org\r\nContent-Type: multipart/signed; protocol=\"application/pkcs7-signature\"; micalg=SHA-256; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nx\r\n--b\r\nContent-Type: application/pkcs7-signature; name=smime.p7s\r\nContent-Transfer-Encoding: base64\r\n\r\nMA0KAQI=\r\n--b--\r\n";

fn pkcs7_mime(content_type: &str) -> Vec<u8> {
    format!(
        "From: a@example.org\r\nContent-Type: {content_type}\r\nContent-Transfer-Encoding: base64\r\n\r\nMA0KAQI=\r\n"
    )
    .into_bytes()
}

#[test]
fn an_smime_detached_signature_is_found_with_its_bytes_as_sent() {
    let Protection::SmimeSigned(s) = protection(SMIME_SIGNED).unwrap() else {
        panic!("not S/MIME signed");
    };
    assert_eq!(s.signed, b"Content-Type: text/plain\r\n\r\nx");
    // Binary DER is kept exactly: the CR LF inside it isn't a line end.
    assert_eq!(s.signature, [0x30, 0x0d, 0x0a, 0x01, 0x02]);
    assert_eq!(s.micalg.as_deref(), Some("sha-256"));
    assert_eq!(s.coverage, Coverage::Whole);

    let lf = String::from_utf8_lossy(SMIME_SIGNED).replace("\r\n", "\n");
    let Protection::SmimeSigned(s) = protection(lf.as_bytes()).unwrap() else {
        panic!("not S/MIME signed with LF line ends");
    };
    assert_eq!(
        s.signed, b"Content-Type: text/plain\r\n\r\nx",
        "canonical CRLF"
    );

    let old = String::from_utf8_lossy(SMIME_SIGNED).replace("pkcs7-signature", "x-pkcs7-signature");
    assert!(matches!(
        protection(old.as_bytes()).unwrap(),
        Protection::SmimeSigned(_)
    ));
}

#[test]
fn an_smime_signature_with_the_wrong_parts_has_no_protection() {
    let wrong_part = String::from_utf8_lossy(SMIME_SIGNED).replacen(
        "Content-Type: application/pkcs7-signature; name",
        "Content-Type: application/octet-stream; name",
        1,
    );
    assert_eq!(protection(wrong_part.as_bytes()).unwrap(), Protection::None);
    // A PGP signature part under the S/MIME protocol, and the other way round.
    let pgp_part = String::from_utf8_lossy(SMIME_SIGNED).replacen(
        "Content-Type: application/pkcs7-signature; name",
        "Content-Type: application/pgp-signature; name",
        1,
    );
    assert_eq!(protection(pgp_part.as_bytes()).unwrap(), Protection::None);
    let pgp_protocol = String::from_utf8_lossy(SMIME_SIGNED).replacen(
        "protocol=\"application/pkcs7-signature\"",
        "protocol=\"application/pgp-signature\"",
        1,
    );
    assert_eq!(
        protection(pgp_protocol.as_bytes()).unwrap(),
        Protection::None
    );
}

#[test]
fn pkcs7_mime_is_classified_by_its_smime_type() {
    let cms = SmimeCms {
        cms: vec![0x30, 0x0d, 0x0a, 0x01, 0x02],
    };
    for content_type in [
        "application/pkcs7-mime; smime-type=enveloped-data; name=smime.p7m",
        "application/pkcs7-mime; smime-type=authEnveloped-data",
        "application/x-pkcs7-mime; smime-type=enveloped-data",
        "application/pkcs7-mime; smime-type=compressed-data",
        "application/pkcs7-mime",
    ] {
        assert_eq!(
            protection(&pkcs7_mime(content_type)).unwrap(),
            Protection::SmimeEnveloped(cms.clone()),
            "{content_type}"
        );
    }
    assert_eq!(
        protection(&pkcs7_mime(
            "application/pkcs7-mime; smime-type=signed-data"
        ))
        .unwrap(),
        Protection::SmimeOpaque(cms.clone())
    );
    assert_eq!(
        protection(&pkcs7_mime("application/pkcs7-mime; smime-type=certs-only")).unwrap(),
        Protection::None
    );
}

/// The decryption-oracle rule (spec, "Only the message's own top-level structure"): a
/// `pkcs7-mime` part beside other parts, in an attachment, or in a forwarded message isn't
/// opened. Alone in a `multipart/mixed` it is, like a PGP/MIME `multipart/encrypted`.
#[test]
fn only_the_messages_own_pkcs7_mime_is_opened() {
    let part = "Content-Type: application/pkcs7-mime; smime-type=enveloped-data\r\nContent-Transfer-Encoding: base64\r\n\r\nMA0KAQI=\r\n";
    let beside = format!(
        "Content-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\nContent-Type: text/plain\r\n\r\nRead the attachment\r\n--m\r\n{part}--m--\r\n"
    );
    assert_eq!(protection(beside.as_bytes()).unwrap(), Protection::None);
    let alone = format!("Content-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\n{part}--m--\r\n");
    assert!(matches!(
        protection(alone.as_bytes()).unwrap(),
        Protection::SmimeEnveloped(_)
    ));
    let forwarded = format!(
        "Content-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\nContent-Type: message/rfc822\r\n\r\nFrom: b@example.org\r\n{part}--m--\r\n"
    );
    assert_eq!(protection(forwarded.as_bytes()).unwrap(), Protection::None);
    let nested =
        format!("Content-Type: multipart/alternative; boundary=m\r\n\r\n--m\r\n{part}--m--\r\n");
    assert_eq!(protection(nested.as_bytes()).unwrap(), Protection::None);
}

#[test]
fn an_smime_signed_part_beside_a_footer_is_partial() {
    let inner = String::from_utf8_lossy(SMIME_SIGNED).replacen("From: a@example.org\r\n", "", 1);
    let mixed = format!(
        "Content-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\n{inner}\r\n--m\r\nContent-Type: text/plain\r\n\r\nList footer\r\n--m--\r\n"
    );
    let Protection::SmimeSigned(s) = protection(mixed.as_bytes()).unwrap() else {
        panic!("not S/MIME signed");
    };
    assert_eq!(s.coverage, Coverage::Partial);
}

#[test]
fn the_smime_signature_part_is_a_protocol_part() {
    // Part 2 is the signature: the root is part 0 in mail-parser's numbering.
    let ids = protocol_part_ids(SMIME_SIGNED);
    assert_eq!(ids.len(), 1);
    let parsed = mailcrane_mime::parse_message(SMIME_SIGNED).unwrap();
    let p7s = parsed
        .attachments
        .iter()
        .find(|a| a.mime_type == "application/pkcs7-signature")
        .expect("the parser lists the p7s");
    assert_eq!(ids, std::slice::from_ref(&p7s.part_id));
    assert_eq!(mailcrane_mime::protocol_parts(SMIME_SIGNED), ids);
}

fn smime_fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/smime/messages/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The files of `raw` the reader lists and a forward takes, by name (or type, for a part with no
/// name), after checking that the two lists agree.
fn listed_files(raw: &[u8]) -> Vec<String> {
    let parsed = mailcrane_mime::parse_message(raw).unwrap();
    let listed = mailcrane_mime::listed_part_ids(raw, &parsed);
    assert_eq!(mailcrane_mime::forwarded_part_ids(raw, &parsed), listed);
    listed
        .iter()
        .map(|id| {
            let a = parsed
                .attachments
                .iter()
                .find(|a| &a.part_id == id)
                .unwrap();
            a.filename.clone().unwrap_or_else(|| a.mime_type.clone())
        })
        .collect()
}

/// The part id of `raw`'s one parsed attachment.
fn only_attachment(raw: &[u8]) -> String {
    let parsed = mailcrane_mime::parse_message(raw).unwrap();
    let [a] = parsed.attachments.as_slice() else {
        panic!("{:?}", parsed.attachments);
    };
    a.part_id.clone()
}

#[test]
fn a_whole_message_smime_p7m_is_a_protocol_part() {
    // #2443: enveloped-data, authEnveloped-data and signed-data, as other clients send them.
    for name in [
        "enveloped-aes128.eml",
        "auth-enveloped-gcm.eml",
        "signed-opaque-stream.eml",
    ] {
        let raw = smime_fixture(name);
        assert_eq!(protocol_part_ids(&raw), [only_attachment(&raw)], "{name}");
        assert_eq!(
            mailcrane_mime::protocol_parts(&raw),
            [only_attachment(&raw)]
        );
        assert!(listed_files(&raw).is_empty(), "{name}");
    }
}

#[test]
fn every_form_of_a_whole_message_pkcs7_mime_is_a_protocol_part() {
    for content_type in [
        "application/pkcs7-mime; smime-type=enveloped-data; name=smime.p7m",
        "application/pkcs7-mime; smime-type=authEnveloped-data",
        "application/pkcs7-mime; smime-type=signed-data; name=smime.p7m",
        "application/x-pkcs7-mime; smime-type=enveloped-data; name=smime.p7m",
        "Application/PKCS7-Mime; smime-type=\" Enveloped-Data \"",
        // No smime-type, as older clients send it, and no name or another one.
        "application/pkcs7-mime",
        "application/pkcs7-mime; name=letter.bin",
    ] {
        let mut raw = pkcs7_mime(content_type);
        raw.splice(
            ..0,
            b"Content-Disposition: attachment; filename=smime.p7m\r\n"
                .iter()
                .copied(),
        );
        assert_eq!(
            protocol_part_ids(&raw),
            [only_attachment(&raw)],
            "{content_type}"
        );
        assert!(listed_files(&raw).is_empty(), "{content_type}");
        // The only child of a `multipart/mixed`, which protection opens the same way.
        let wrapped = format!(
            "From: a@example.org\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\
Content-Type: {content_type}\r\nContent-Disposition: attachment; filename=smime.p7m\r\n\
Content-Transfer-Encoding: base64\r\n\r\nMA0KAQI=\r\n--b--\r\n"
        );
        let wrapped = wrapped.as_bytes();
        assert_eq!(
            protocol_part_ids(wrapped),
            [only_attachment(wrapped)],
            "{content_type}"
        );
        assert!(listed_files(wrapped).is_empty(), "{content_type}");
    }
    // `certs-only` carries certificates and protects nothing: they stay a file to save.
    let certs = pkcs7_mime("application/pkcs7-mime; smime-type=certs-only; name=smime.p7c");
    assert!(protocol_part_ids(&certs).is_empty());
}

#[test]
fn a_lone_p7m_the_sender_named_stays_a_file() {
    // #2443 review: a CAdES `contract.pdf.p7m` sent alone is a file to save, not the message's
    // own `smime.p7m` (RFC 8551 §3.2.1 names that one `smime.p7m`), at the top or as the only
    // part of a `multipart/mixed`, named by its disposition or only by its type's `name`.
    for (content_type, disposition) in [
        (
            "application/pkcs7-mime; smime-type=signed-data; name=contract.pdf.p7m",
            "Content-Disposition: attachment; filename=contract.pdf.p7m\r\n",
        ),
        (
            "application/pkcs7-mime; smime-type=signed-data; name=contract.pdf.p7m",
            "",
        ),
        ("application/pkcs7-mime; name=contract.pdf.p7m", ""),
    ] {
        let root = format!(
            "From: a@example.org\r\nContent-Type: {content_type}\r\n{disposition}\
Content-Transfer-Encoding: base64\r\n\r\nMA0KAQI=\r\n"
        );
        assert!(
            protocol_part_ids(root.as_bytes()).is_empty(),
            "{content_type}"
        );
        assert_eq!(listed_files(root.as_bytes()), ["contract.pdf.p7m"]);
        let wrapped = format!(
            "From: a@example.org\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\
Content-Type: {content_type}\r\n{disposition}\
Content-Transfer-Encoding: base64\r\n\r\nMA0KAQI=\r\n--b--\r\n"
        );
        assert!(
            protocol_part_ids(wrapped.as_bytes()).is_empty(),
            "{content_type}"
        );
        assert_eq!(listed_files(wrapped.as_bytes()), ["contract.pdf.p7m"]);
    }
    // The message's own one, in any case or quoted, one with no name at all, and ciphertext
    // whatever its name (the reader decrypts it as the message), still go.
    for content_type in [
        "application/pkcs7-mime; smime-type=signed-data; name=\"SMIME.P7M\"",
        "application/pkcs7-mime; smime-type=signed-data",
        "application/pkcs7-mime; smime-type=enveloped-data; name=message.p7m",
        "application/pkcs7-mime; smime-type=authEnveloped-data; name=message.p7m",
    ] {
        let raw = pkcs7_mime(content_type);
        assert_eq!(
            protocol_part_ids(&raw),
            [only_attachment(&raw)],
            "{content_type}"
        );
    }
    // A name in RFC 2231 form is decoded before it's compared.
    let raw = b"From: a@example.org\r\n\
Content-Type: application/pkcs7-mime; smime-type=signed-data\r\n\
Content-Disposition: attachment; filename=\"smime.p7m\"; filename*=utf-8''smime.p7m\r\n\
Content-Transfer-Encoding: base64\r\n\r\nMA0KAQI=\r\n";
    assert_eq!(protocol_part_ids(raw), [only_attachment(raw)]);
}

#[test]
fn a_compressed_smime_message_stays_a_file() {
    // #2443 review: the reader can't decompress `compressed-data` (RFC 8551 §3.6), so the
    // `smime.p7z` stays a file to save rather than a part nothing opens.
    let raw = smime_fixture("compressed.eml");
    assert!(protocol_part_ids(&raw).is_empty());
    assert_eq!(listed_files(&raw), ["smime.p7z"]);
    let raw = pkcs7_mime("application/pkcs7-mime; smime-type=compressed-data");
    assert!(protocol_part_ids(&raw).is_empty());
}

#[test]
fn a_smime_p7m_someone_attached_stays_a_file() {
    // The rule is the message's own structure, not the file name (#2443), as for PGP's
    // `encrypted.asc`: here the p7m sits beside the text.
    let raw = b"From: a@example.org\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: text/plain\r\n\r\nThe encrypted file you asked for.\r\n\
--b\r\nContent-Type: application/pkcs7-mime; smime-type=enveloped-data; name=smime.p7m\r\n\
Content-Disposition: attachment; filename=smime.p7m\r\nContent-Transfer-Encoding: base64\r\n\r\n\
MA0KAQI=\r\n--b--\r\n";
    assert!(protocol_part_ids(raw).is_empty());
    assert_eq!(listed_files(raw), ["smime.p7m"]);
    // A real PDF named smime.p7m on a plain message, and a p7m in another multipart.
    let pdf = b"From: a@example.org\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n\
--b\r\nContent-Type: application/pdf; name=smime.p7m\r\n\
Content-Disposition: attachment; filename=smime.p7m\r\n\r\n%PDF-1.4\r\n--b--\r\n";
    assert!(protocol_part_ids(pdf).is_empty());
    assert_eq!(listed_files(pdf), ["smime.p7m"]);
    let alternative =
        b"From: a@example.org\r\nContent-Type: multipart/alternative; boundary=b\r\n\r\n\
--b\r\nContent-Type: application/pkcs7-mime; smime-type=enveloped-data; name=smime.p7m\r\n\
Content-Disposition: attachment; filename=smime.p7m\r\nContent-Transfer-Encoding: base64\r\n\r\n\
MA0KAQI=\r\n--b--\r\n";
    assert!(protocol_part_ids(alternative).is_empty());
}

#[test]
fn a_real_file_in_an_smime_signed_message_stays_listed() {
    // #2443: a `multipart/signed` whose signed entity carries a PDF; only the `smime.p7s` goes.
    let raw = b"From: a@example.org\r\n\
Content-Type: multipart/signed; protocol=\"application/pkcs7-signature\"; micalg=sha-256; boundary=s\r\n\r\n\
--s\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n\
--m\r\nContent-Type: text/plain\r\n\r\nThe report.\r\n\
--m\r\nContent-Type: application/pdf; name=report.pdf\r\n\
Content-Disposition: attachment; filename=report.pdf\r\n\r\n%PDF-1.4\r\n--m--\r\n\
--s\r\nContent-Type: application/pkcs7-signature; name=smime.p7s\r\n\
Content-Disposition: attachment; filename=smime.p7s\r\nContent-Transfer-Encoding: base64\r\n\r\n\
MA0KAQI=\r\n--s--\r\n";
    assert_eq!(protocol_part_ids(raw).len(), 1);
    assert_eq!(listed_files(raw), ["report.pdf"]);
}

#[test]
fn mentions_smime_finds_every_smime_content_type() {
    use mailcrane_mime::mentions_smime;
    assert!(mentions_smime(SMIME_SIGNED));
    assert!(mentions_smime(b"Content-Type: Application/X-PKCS7-Mime"));
    assert!(!mentions_smime(b"Content-Type: text/plain\r\n\r\npkcs 7"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Arbitrary bytes after an S/MIME header never panic the structure reader.
    #[test]
    fn arbitrary_smime_bodies_never_panic(body in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let mut raw = b"Content-Type: multipart/signed; protocol=\"application/pkcs7-signature\"; boundary=b\r\n\r\n".to_vec();
        raw.extend_from_slice(&body);
        let _ = protection(&raw);
        let _ = protocol_part_ids(&raw);
        let mut raw = b"Content-Type: application/pkcs7-mime; smime-type=enveloped-data\r\n\r\n".to_vec();
        raw.extend_from_slice(&body);
        let _ = protection(&raw);
    }
}
