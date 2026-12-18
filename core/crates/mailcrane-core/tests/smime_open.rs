//! Opening S/MIME mail when it's read (#667): the spec's status table, row by row, through
//! `smime::open::open_stored` with the in-Rust test keystore and chain validator. The fixtures are
//! `tests/fixtures/smime/messages/`, made by `openssl cms`; what each must open as comes from the
//! spec's table and OpenSSL's own verdicts (the `.expected` files), not from this code.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use base64::Engine as _;
use mailcrane_core::pgp::{
    self, Binding, CannotDecrypt, ContentKind, Coverage, Encryption, Integrity, Opened, Scheme,
    Signature,
};
use mailcrane_core::smime::open::{open_protected, open_stored, SmimeKeys};
use mailcrane_core::smime::{self, SmimeCertSource};
use mailcrane_smime::test_ops::{TestChainValidator, TestKeyOps};
use mailcrane_smime::{ChainStatus, SmimeKeyStore};
use mailcrane_store::{AccountId, NewAccount, Security, Store};

const PASSWORD: &str = "fixture-password";
/// 15 Jan 2027: inside every fixture certificate's validity but bob-expired's.
const NOW: i64 = 1_800_000_000;

fn message(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/smime/messages/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn fingerprint(der: &str) -> String {
    mailcrane_smime::parse_certificate(&message(der))
        .unwrap_or_else(|e| panic!("{der}: {e}"))
        .fingerprint
}

fn account(email: &str) -> NewAccount {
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

/// A store with `owner`'s account, its `.p12` imported into a fresh test keystore.
struct Setup {
    _dir: tempfile::TempDir,
    store: Store,
    account: AccountId,
    keys: TestKeyOps,
    validator: TestChainValidator,
}

fn setup(owner: &str) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let account = store
        .insert_account(&account(&format!("{owner}@example.org")))
        .unwrap();
    let keys = TestKeyOps::new();
    smime::import_pkcs12(
        &store,
        &keys,
        account,
        &message(&format!("{owner}.p12")),
        PASSWORD,
        NOW,
    )
    .unwrap();
    Setup {
        _dir: dir,
        store,
        account,
        keys,
        validator: TestChainValidator::new(vec![message("ca.der")]),
    }
}

impl Setup {
    fn open_raw(&self, raw: &[u8], from: &str) -> Option<Opened> {
        open_stored(
            &self.store,
            self.account,
            &self.keys,
            &self.validator,
            raw,
            from,
            NOW,
        )
        .unwrap()
    }

    fn open(&self, name: &str, from: &str) -> Opened {
        self.open_raw(&message(&format!("{name}.eml")), from)
            .unwrap_or_else(|| panic!("{name}: not opened as S/MIME"))
    }

    fn peers(&self) -> Vec<String> {
        smime::certificates(&self.store, self.account)
            .unwrap()
            .into_iter()
            .filter(|row| row.source == SmimeCertSource::Peer)
            .map(|row| row.fingerprint)
            .collect()
    }
}

/// One row of the spec's status table.
#[derive(Debug)]
struct Row {
    encryption: Encryption,
    signature: Signature,
    integrity: Option<Integrity>,
    coverage: Coverage,
    chain: Option<ChainStatus>,
}

fn check(name: &str, opened: &Opened, row: &Row) {
    let s = &opened.status;
    assert_eq!(s.scheme, Scheme::Smime, "{name}: scheme");
    let detail = s
        .smime
        .unwrap_or_else(|| panic!("{name}: no S/MIME detail"));
    assert!(
        !detail.revocation_checked,
        "{name}: revocation is never checked"
    );
    assert_eq!(s.encryption, row.encryption, "{name}: encryption");
    assert_eq!(s.signature, row.signature, "{name}: signature");
    assert_eq!(detail.integrity, row.integrity, "{name}: integrity");
    assert_eq!(s.coverage, row.coverage, "{name}: coverage");
    assert_eq!(detail.chain, row.chain, "{name}: chain");
    assert_eq!(
        s.text_only(),
        row.integrity == Some(Integrity::Unauthenticated),
        "{name}: text only exactly when unauthenticated"
    );
}

fn valid(signer: &str, binding: Binding) -> Signature {
    Signature::Valid {
        fingerprint: fingerprint(&format!("{signer}.der")),
        binding,
    }
}

fn signed(signature: Signature, chain: Option<ChainStatus>) -> Row {
    Row {
        encryption: Encryption::None,
        signature,
        integrity: None,
        coverage: Coverage::Whole,
        chain,
    }
}

fn cannot(reason: CannotDecrypt) -> Row {
    Row {
        encryption: Encryption::CannotDecrypt(reason),
        signature: Signature::None,
        integrity: None,
        coverage: Coverage::Whole,
        chain: None,
    }
}

fn cbc_unsigned() -> Row {
    Row {
        encryption: Encryption::Decrypted,
        signature: Signature::None,
        integrity: Some(Integrity::Unauthenticated),
        coverage: Coverage::Partial,
        chain: None,
    }
}

#[test]
fn every_signed_fixture_opens_as_the_status_table_says() {
    let alice = setup("alice");
    let on_file = || valid("bob", Binding::OnFileForSender);
    let trusted = Some(ChainStatus::Trusted);
    let rows = [
        (
            "signed-trusted",
            "bob@example.org",
            signed(on_file(), trusted),
        ),
        // From is erin; the certificate names bob.
        (
            "signed-other-address",
            "erin@example.org",
            signed(valid("bob", Binding::NotOnFileForSender), trusted),
        ),
        (
            "signed-self-signed",
            "bob@example.org",
            signed(
                valid("bob-self-signed", Binding::NotOnFileForSender),
                Some(ChainStatus::Untrusted),
            ),
        ),
        (
            "signed-expired",
            "bob@example.org",
            signed(
                valid("bob-expired", Binding::NotOnFileForSender),
                Some(ChainStatus::Expired),
            ),
        ),
        // A TLS server certificate: it verifies, but may not sign mail.
        (
            "signed-server-auth",
            "bob@example.org",
            signed(
                valid("bob-server-auth", Binding::NotOnFileForSender),
                Some(ChainStatus::Untrusted),
            ),
        ),
        (
            "signed-tampered",
            "bob@example.org",
            signed(
                Signature::Bad {
                    fingerprint: fingerprint("bob.der"),
                },
                None,
            ),
        ),
        (
            "signed-sha1",
            "bob@example.org",
            signed(
                Signature::WeakHash {
                    fingerprint: fingerprint("bob.der"),
                },
                trusted,
            ),
        ),
        (
            "signed-md5",
            "bob@example.org",
            signed(Signature::Unreadable, None),
        ),
        (
            "signed-opaque-stream",
            "bob@example.org",
            signed(on_file(), trusted),
        ),
        ("signed-pss", "bob@example.org", signed(on_file(), trusted)),
        (
            "signed-cades",
            "bob@example.org",
            signed(on_file(), trusted),
        ),
        (
            "signed-no-attributes",
            "bob@example.org",
            signed(on_file(), trusted),
        ),
        (
            "signed-with-chain",
            "bob@example.org",
            signed(on_file(), trusted),
        ),
        (
            "signed-ecdsa",
            "carol@example.org",
            signed(valid("carol", Binding::OnFileForSender), trusted),
        ),
        // The From address is compared without regard to case.
        (
            "signed-trusted",
            "Bob@EXAMPLE.org",
            signed(on_file(), trusted),
        ),
        // A From address the certificate does not name.
        (
            "signed-trusted",
            "alice@example.org",
            signed(valid("bob", Binding::NotOnFileForSender), trusted),
        ),
    ];
    for (name, from, row) in rows {
        let opened = alice.open(name, from);
        check(name, &opened, &row);
    }
}

#[test]
fn a_signed_message_shows_what_was_signed() {
    let alice = setup("alice");
    for name in ["signed-trusted", "signed-opaque-stream"] {
        let opened = alice.open(name, "bob@example.org");
        let content = opened.content.unwrap_or_else(|| panic!("{name}: content"));
        assert_eq!(content.kind, ContentKind::Entity);
        let text = String::from_utf8_lossy(&content.bytes);
        assert!(
            text.contains("Hello from the example.org S/MIME message fixtures."),
            "{name}"
        );
    }
}

/// A CBC layer made SignedInside by a detached signature inside shows only what the signature
/// covers: the multipart/signed wrapper round it (headers, preamble, epilogue) is unauthenticated
/// plaintext a CBC gadget could change, so it's never shown under that status.
#[test]
fn signed_inside_cbc_shows_only_the_signed_part() {
    let alice = setup("alice");
    let opened = alice.open("enveloped-signed-inside", "bob@example.org");
    assert_eq!(
        opened.status.smime.as_ref().unwrap().integrity,
        Some(Integrity::SignedInside)
    );
    let content = opened.content.unwrap();
    let text = String::from_utf8_lossy(&content.bytes);
    assert!(text.contains("<b>from</b>"));
    assert!(!text.to_ascii_lowercase().contains("multipart/signed"));
    assert!(!text.contains("pkcs7-signature"));
}

/// The decrypted bytes, against what `openssl cms -decrypt` wrote.
fn expected(name: &str) -> Vec<u8> {
    message(&format!("{name}.expected"))
}

#[test]
fn every_encrypted_fixture_opens_as_the_status_table_says() {
    let alice = setup("alice");
    let on_file = || valid("bob", Binding::OnFileForSender);
    let trusted = Some(ChainStatus::Trusted);
    for name in [
        "enveloped-cbc",
        "enveloped-aes128",
        "enveloped-ski",
        "enveloped-oaep",
        "enveloped-oaep-sha256",
        "enveloped-stream",
        "enveloped-two-recipients",
    ] {
        let opened = alice.open(name, "bob@example.org");
        check(name, &opened, &cbc_unsigned());
        let content = opened.content.unwrap_or_else(|| panic!("{name}: content"));
        assert_eq!(
            *content.bytes,
            expected(name),
            "{name}: as OpenSSL decrypts it"
        );
    }
    let rows = [
        (
            "enveloped-signed-inside",
            Row {
                encryption: Encryption::Decrypted,
                signature: on_file(),
                integrity: Some(Integrity::SignedInside),
                coverage: Coverage::Whole,
                chain: trusted,
            },
        ),
        (
            "auth-enveloped-gcm-signed-inside",
            Row {
                encryption: Encryption::Decrypted,
                signature: on_file(),
                integrity: Some(Integrity::Authenticated),
                coverage: Coverage::Whole,
                chain: trusted,
            },
        ),
        (
            "auth-enveloped-gcm",
            Row {
                encryption: Encryption::Decrypted,
                signature: Signature::None,
                integrity: Some(Integrity::Authenticated),
                coverage: Coverage::Whole,
                chain: None,
            },
        ),
        ("enveloped-for-dave", cannot(CannotDecrypt::NoSecretKey)),
        ("enveloped-des3", cannot(CannotDecrypt::Unsupported)),
        ("compressed", cannot(CannotDecrypt::Unsupported)),
        // alice has no EC key: the EC recipient isn't hers.
        ("enveloped-ec", cannot(CannotDecrypt::NoSecretKey)),
    ];
    for (name, row) in rows {
        let opened = alice.open(name, "bob@example.org");
        check(name, &opened, &row);
        if row.encryption == Encryption::Decrypted {
            let content = opened.content.unwrap_or_else(|| panic!("{name}: content"));
            let whole = expected(name);
            if row.integrity == Some(Integrity::SignedInside) {
                // Only the signed part of the multipart/signed: what the signature covers.
                assert!(content.bytes.len() < whole.len(), "{name}: the signed part");
                assert!(
                    whole
                        .windows(content.bytes.len())
                        .any(|w| w == content.bytes.as_slice()),
                    "{name}: the signed part"
                );
            } else {
                assert_eq!(*content.bytes, whole, "{name}: the whole entity");
            }
        } else {
            assert!(opened.content.is_none(), "{name}: nothing shown");
        }
    }
}

#[test]
fn an_untyped_opaque_signature_inside_is_read_as_signed() {
    // Older clients label the signed layer application/x-pkcs7-mime with no smime-type: only the
    // CMS says it's signed-data. Its signature still counts, and what it signed is shown.
    let alice = setup("alice");
    let name = "enveloped-untyped-signed-inside";
    let opened = alice.open(name, "bob@example.org");
    let row = Row {
        encryption: Encryption::Decrypted,
        signature: valid("bob", Binding::OnFileForSender),
        integrity: Some(Integrity::SignedInside),
        coverage: Coverage::Whole,
        chain: Some(ChainStatus::Trusted),
    };
    check(name, &opened, &row);
    let content = opened.content.unwrap();
    assert!(String::from_utf8_lossy(&content.bytes).contains("<b>from</b>"));
}

#[test]
fn an_ec_recipient_is_unsupported_for_its_own_key() {
    // carol's own key is P-256: key agreement, which this release doesn't decrypt.
    let carol = setup("carol");
    let opened = carol.open("enveloped-ec", "bob@example.org");
    check("enveloped-ec", &opened, &cannot(CannotDecrypt::Unsupported));
}

#[test]
fn a_key_gone_from_the_keystore_is_keys_unavailable() {
    // A device transfer: the certificate row came along, the keystore key didn't.
    let alice = setup("alice");
    let alias = smime::key_alias(alice.account, &fingerprint("alice.der"));
    alice.keys.delete_key(&alias).unwrap();
    let opened = alice.open("enveloped-cbc", "bob@example.org");
    check(
        "enveloped-cbc",
        &opened,
        &cannot(CannotDecrypt::KeysUnavailable),
    );
}

/// `eml`'s CMS, decoded.
fn cms_of(eml: &[u8]) -> Vec<u8> {
    let body = eml.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let text: Vec<u8> = eml[body..]
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap()
}

/// An `application/pkcs7-mime` message from bob to alice holding `cms`.
fn pkcs7_message(cms: &[u8], smime_type: &str) -> Vec<u8> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(cms);
    let mut out = format!(
        "From: bob@example.org\r\nTo: alice@example.org\r\nSubject: changed\r\nMIME-Version: 1.0\r\n\
         Content-Type: application/pkcs7-mime; smime-type={smime_type}; name=\"smime.p7m\"\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n"
    );
    for line in encoded.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(line));
        out.push_str("\r\n");
    }
    out.into_bytes()
}

#[test]
fn a_flipped_gcm_tag_bit_is_not_integrity_protected() {
    let alice = setup("alice");
    let mut cms = cms_of(&message("auth-enveloped-gcm-signed-inside.eml"));
    // The MAC is the last element (RFC 5083 §2.1, no unauthAttrs here).
    let last = cms.len() - 1;
    cms[last] ^= 0x01;
    let opened = alice
        .open_raw(
            &pkcs7_message(&cms, "authEnveloped-data"),
            "bob@example.org",
        )
        .unwrap();
    check(
        "tag flipped",
        &opened,
        &cannot(CannotDecrypt::NotIntegrityProtected),
    );
    assert!(opened.content.is_none());
    assert!(alice.peers().is_empty(), "nothing stored");
}

#[test]
fn a_cbc_gadget_inside_a_signed_message_is_bad_and_shown_as_text_only() {
    // EFAIL's CBC gadget, against sign-then-encrypt: flipping one ciphertext bit flips the same
    // bit of the next plaintext block (and garbles its own). The bit chosen lands in the signed
    // HTML, so the plaintext the attacker changed decrypts without any error.
    let alice = setup("alice");
    let name = "enveloped-signed-inside";
    let plain = expected(name);
    let target = plain.windows(9).position(|w| w == b"fixtures.").unwrap();
    let mut cms = cms_of(&message(&format!("{name}.eml")));
    // AES-CBC with PKCS #7 padding, the ciphertext last in the CMS (definite lengths).
    let ciphertext_len = (plain.len() / 16 + 1) * 16;
    let start = cms.len() - ciphertext_len;
    cms[start + target - 16] ^= 0x20; // "f" becomes "F"
    let opened = alice
        .open_raw(&pkcs7_message(&cms, "enveloped-data"), "bob@example.org")
        .unwrap();
    let s = &opened.status;
    assert_eq!(s.encryption, Encryption::Decrypted);
    assert_eq!(
        s.signature,
        Signature::Bad {
            fingerprint: fingerprint("bob.der")
        }
    );
    let detail = s.smime.unwrap();
    assert_eq!(detail.integrity, Some(Integrity::Unauthenticated));
    assert_eq!(s.coverage, Coverage::Partial);
    assert!(s.text_only(), "never rendered as HTML");
    let content = opened.content.unwrap();
    assert!(
        String::from_utf8_lossy(&content.bytes).contains("Fixtures."),
        "the gadget did change the plaintext"
    );
    assert!(alice.peers().is_empty(), "a bad signature stores nothing");
}

#[test]
fn layers_open_up_to_three_and_a_fourth_is_over_the_limit() {
    let alice = setup("alice");
    let opened = alice.open("enveloped-nested-3", "bob@example.org");
    check("enveloped-nested-3", &opened, &cbc_unsigned());
    assert_eq!(
        *opened.content.unwrap().bytes,
        expected("enveloped-cbc"),
        "the innermost entity"
    );
    let opened = alice.open("enveloped-nested-4", "bob@example.org");
    check(
        "enveloped-nested-4",
        &opened,
        &cannot(CannotDecrypt::OverLimit),
    );
    assert!(opened.content.is_none());
}

#[test]
fn openpgp_inside_smime_is_shown_and_never_opened() {
    let alice = setup("alice");
    let opened = alice.open("enveloped-pgp-inside", "bob@example.org");
    check("enveloped-pgp-inside", &opened, &cbc_unsigned());
    assert_eq!(
        *opened.content.unwrap().bytes,
        expected("enveloped-pgp-inside"),
        "the OpenPGP message as it is"
    );
}

#[test]
fn a_peer_certificate_is_stored_only_from_a_valid_trusted_signature_naming_the_sender() {
    let alice = setup("alice");
    for (name, from) in [
        ("signed-self-signed", "bob@example.org"),
        ("signed-expired", "bob@example.org"),
        ("signed-server-auth", "bob@example.org"),
        ("signed-tampered", "bob@example.org"),
        ("signed-sha1", "bob@example.org"),
        ("signed-other-address", "erin@example.org"),
        ("enveloped-cbc", "bob@example.org"),
        ("auth-enveloped-gcm", "bob@example.org"),
        ("signed-with-chain", "carol@example.org"),
    ] {
        alice.open(name, from);
        assert!(
            alice.peers().is_empty(),
            "{name} from {from}: nothing stored"
        );
    }
    alice.open("enveloped-signed-inside", "bob@example.org");
    let bob = fingerprint("bob.der");
    assert_eq!(alice.peers(), std::slice::from_ref(&bob));
    // Again, and from the detached and the GCM message: still one row.
    alice.open("signed-trusted", "bob@example.org");
    alice.open("auth-enveloped-gcm-signed-inside", "bob@example.org");
    assert_eq!(alice.peers(), [bob]);
    alice.open("signed-ecdsa", "carol@example.org");
    assert_eq!(alice.peers().len(), 2);
}

#[test]
fn a_failed_peer_write_never_fails_the_open() {
    // The account is gone: `add_peer_certificate` fails, the open still succeeds.
    let alice = setup("alice");
    let keys = TestKeyOps::new();
    let opened = open_stored(
        &alice.store,
        AccountId(9_999),
        &keys,
        &alice.validator,
        &message("signed-trusted.eml"),
        "bob@example.org",
        NOW,
    )
    .unwrap()
    .unwrap();
    check(
        "signed-trusted",
        &opened,
        &signed(
            valid("bob", Binding::OnFileForSender),
            Some(ChainStatus::Trusted),
        ),
    );
}

#[test]
fn openpgp_mail_and_plain_mail_are_not_smime() {
    let alice = setup("alice");
    let pgp_dir = format!("{}/../../../tests/fixtures/pgp", env!("CARGO_MANIFEST_DIR"));
    for name in [
        "encrypted.eml",
        "inline-signed.eml",
        "encrypted-swapped.eml",
    ] {
        let raw = std::fs::read(format!("{pgp_dir}/{name}")).unwrap();
        assert!(
            alice.open_raw(&raw, "alice@example.org").is_none(),
            "{name}"
        );
    }
    let plain = b"From: bob@example.org\r\nSubject: hi\r\n\r\nHello\r\n";
    assert!(alice.open_raw(plain, "bob@example.org").is_none());
    // And OpenPGP's reader leaves S/MIME to this one.
    for name in [
        "signed-trusted.eml",
        "enveloped-cbc.eml",
        "signed-opaque-stream.eml",
    ] {
        let mut secrets = |_: &pgp::Recipients| pgp::Secrets {
            keys: Vec::new(),
            missing: None,
        };
        assert!(
            pgp::open_protected(&message(name), "bob@example.org", &[], &mut secrets).is_none(),
            "{name}"
        );
    }
}

#[test]
fn open_protected_takes_the_keys_it_is_given() {
    // Without the store: own certificates and aliases straight from the caller.
    let keys = TestKeyOps::new();
    let contents = mailcrane_smime::pkcs12::parse(&message("alice.p12"), PASSWORD).unwrap();
    keys.import_private_key(
        "alice",
        contents.key.algorithm(),
        contents.key.pkcs8_der(),
        std::slice::from_ref(&contents.leaf.der),
    )
    .unwrap();
    let own = [mailcrane_smime::OwnKey {
        certificate: &contents.leaf,
        alias: "alice",
    }];
    let validator = TestChainValidator::new(vec![message("ca.der")]);
    let ctx = SmimeKeys {
        own: &own,
        ops: &keys,
        validator: &validator,
        now: NOW,
    };
    let opened = open_protected(
        &message("auth-enveloped-gcm-signed-inside.eml"),
        "bob@example.org",
        &ctx,
    )
    .unwrap();
    assert_eq!(opened.status.encryption, Encryption::Decrypted);
    assert_eq!(
        opened.status.signature,
        valid("bob", Binding::OnFileForSender)
    );
    // The chain is judged at the time given: in 2040 bob's certificate has expired.
    let later = SmimeKeys {
        now: 2_208_988_800,
        ..ctx
    };
    let opened = open_protected(&message("signed-trusted.eml"), "bob@example.org", &later).unwrap();
    assert_eq!(
        opened.status.signature,
        valid("bob", Binding::NotOnFileForSender)
    );
    assert_eq!(
        opened.status.smime.unwrap().chain,
        Some(ChainStatus::Expired)
    );
}
