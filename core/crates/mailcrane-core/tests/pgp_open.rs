//! Opening OpenPGP-protected messages when they're read (#526): every fixture in
//! `tests/fixtures/pgp/README.md`'s table, the sender binding, and the stored keys.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::Cell;

use mailcrane_core::pgp::{
    self, open_protected, Binding, CannotDecrypt, Content, ContentKind, Coverage, CryptoStatus,
    Encryption, Opened, PublicKey, Secrets, Signature,
};
use mailcrane_core::secret_at_rest::WrapPolicy;
use mailcrane_mime::protected::{self, Protection};
use mailcrane_pgp::SecretKeyMaterial;
use mailcrane_store::Store;
use mailcrane_testkit::MemoryKeyWrap;

const NOW: i64 = 1_800_000_000;
const ALICE: &str = "7C6021C9856002955781935A0392472B7828E123";
const FROM: &str = "alice@example.org";

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn public(name: &str) -> Vec<u8> {
    let keys = mailcrane_pgp::parse_keys(&fixture(name)).unwrap();
    keys.first().unwrap().public_key_bytes().unwrap()
}

fn alice_secret() -> SecretKeyMaterial {
    let key = mailcrane_pgp::parse_keys(&fixture("alice.sec.asc"))
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    mailcrane_pgp::unlock(key, None).unwrap()
}

/// Opens `name` as alice, with her key on file and `others` known but not on file.
fn open_as_alice(name: &str, from: &str, others: &[&[u8]]) -> Option<Opened> {
    let alice = public("alice.pub.asc");
    let mut keys = vec![PublicKey {
        key: &alice,
        on_file: true,
    }];
    keys.extend(others.iter().map(|key| PublicKey {
        key,
        on_file: false,
    }));
    let mut secrets = || Secrets {
        keys: vec![alice_secret()],
        missing: None,
    };
    open_protected(&fixture(name), from, &keys, &mut secrets)
}

fn valid_on_file() -> Signature {
    Signature::Valid {
        fingerprint: ALICE.into(),
        binding: Binding::OnFileForSender,
    }
}

fn status(encryption: Encryption, signature: Signature, coverage: Coverage) -> CryptoStatus {
    CryptoStatus {
        encryption,
        signature,
        coverage,
    }
}

/// The signed entity of a `multipart/signed`, as [`protected::protection`] finds it.
fn signed_part(raw: &[u8]) -> Vec<u8> {
    match protected::protection(raw).unwrap() {
        Protection::Signed(s) => s.signed,
        other => panic!("not signed: {other:?}"),
    }
}

/// What the content must be, byte for byte.
enum Shows {
    Nothing,
    Entity(Vec<u8>),
    Text(Vec<u8>),
    /// Some content of this kind, checked elsewhere.
    Any(ContentKind),
}

fn check(name: &str, opened: &Opened, shows: &Shows) {
    let content: Option<&Content> = opened.content.as_ref();
    match (shows, content) {
        (Shows::Nothing, None) => {}
        (Shows::Entity(want), Some(c)) => {
            assert_eq!(c.kind, ContentKind::Entity, "{name}");
            assert!(
                c.bytes.as_slice() == want.as_slice(),
                "{name}: content differs"
            );
        }
        (Shows::Text(want), Some(c)) => {
            assert_eq!(c.kind, ContentKind::Text, "{name}");
            assert!(
                c.bytes.as_slice() == want.as_slice(),
                "{name}: text differs"
            );
        }
        (Shows::Any(kind), Some(c)) => {
            assert_eq!(c.kind, *kind, "{name}");
            assert!(!c.bytes.is_empty(), "{name}");
        }
        (_, got) => panic!("{name}: content {got:?}"),
    }
}

/// README.md's status table: every fixture, with alice's keys, From alice.
#[test]
fn every_fixture_gets_its_status() {
    use Coverage::{Partial, Whole};
    use Encryption::{CannotDecrypt as Cannot, Decrypted};
    let inner_text = fixture("inline-encrypted.inner.txt");
    let protected_rows: Vec<(&str, CryptoStatus, Shows)> = vec![
        (
            "encrypted.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Entity(fixture("encrypted.inner.eml")),
        ),
        (
            "encrypted-html-cid.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Entity(fixture("encrypted-html-cid.inner.eml")),
        ),
        (
            "encrypted-other-key.eml",
            status(Cannot(CannotDecrypt::NoSecretKey), Signature::None, Whole),
            Shows::Nothing,
        ),
        (
            "encrypted-bomb.eml",
            status(Cannot(CannotDecrypt::OverLimit), Signature::None, Whole),
            Shows::Nothing,
        ),
        (
            "encrypted-no-mdc.eml",
            status(
                Cannot(CannotDecrypt::NotIntegrityProtected),
                Signature::None,
                Whole,
            ),
            Shows::Nothing,
        ),
        (
            "signed-encrypted-combined.eml",
            status(Decrypted, valid_on_file(), Whole),
            Shows::Entity(fixture("signed-encrypted-combined.inner.eml")),
        ),
        (
            "signed-then-encrypted.eml",
            status(Decrypted, valid_on_file(), Whole),
            Shows::Entity(signed_part(&fixture("signed-then-encrypted.inner.eml"))),
        ),
        (
            "encrypted-in-mixed-sole.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Any(ContentKind::Entity),
        ),
        (
            "encrypted-bad-version.eml",
            status(Cannot(CannotDecrypt::Malformed), Signature::None, Whole),
            Shows::Nothing,
        ),
        (
            "encrypted-swapped.eml",
            status(Cannot(CannotDecrypt::Malformed), Signature::None, Whole),
            Shows::Nothing,
        ),
        (
            "signed.eml",
            status(Encryption::None, valid_on_file(), Whole),
            Shows::Entity(signed_part(&fixture("signed.eml"))),
        ),
        (
            "signed-with-footer.eml",
            status(Encryption::None, valid_on_file(), Partial),
            Shows::Entity(signed_part(&fixture("signed-with-footer.eml"))),
        ),
        (
            "signed-lf.eml",
            status(Encryption::None, valid_on_file(), Whole),
            Shows::Any(ContentKind::Entity),
        ),
        (
            "signed-trailing-space.eml",
            status(Encryption::None, valid_on_file(), Whole),
            Shows::Any(ContentKind::Entity),
        ),
        (
            "signed-trailing-space-stripped.eml",
            status(
                Encryption::None,
                Signature::Bad {
                    fingerprint: ALICE.into(),
                },
                Whole,
            ),
            Shows::Any(ContentKind::Entity),
        ),
        (
            "signed-micalg-mismatch.eml",
            status(Encryption::None, valid_on_file(), Whole),
            Shows::Any(ContentKind::Entity),
        ),
        (
            "signed-changed.eml",
            status(
                Encryption::None,
                Signature::Bad {
                    fingerprint: ALICE.into(),
                },
                Whole,
            ),
            Shows::Any(ContentKind::Entity),
        ),
        (
            "inline-encrypted.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Text(inner_text.clone()),
        ),
        (
            "inline-bom-encrypted.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Text(inner_text),
        ),
        (
            "inline-signed.eml",
            status(Encryption::None, valid_on_file(), Whole),
            Shows::Any(ContentKind::Text),
        ),
        (
            "inline-signed-partial.eml",
            status(Encryption::None, valid_on_file(), Partial),
            Shows::Any(ContentKind::Text),
        ),
        (
            "inline-quoted-then-signed.eml",
            status(Encryption::None, valid_on_file(), Partial),
            Shows::Any(ContentKind::Text),
        ),
        (
            "inline-cut-off-then-signed.eml",
            status(Encryption::None, valid_on_file(), Partial),
            Shows::Any(ContentKind::Text),
        ),
        // Alice's signature was on the ciphertext inside, not on what it decrypts to.
        (
            "encrypted-in-signed-encrypted.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Entity(fixture("encrypted.inner.eml")),
        ),
        // Shown whole; the signed part beside the HTML doesn't vouch for it.
        (
            "partial-signed-in-encrypted.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Entity(fixture("partial-signed-in-encrypted.inner.eml")),
        ),
        // Alice's signature on the whole stands over an unknown key's inside.
        (
            "combined-around-unknown-signed.eml",
            status(Decrypted, valid_on_file(), Whole),
            Shows::Entity(signed_part(&fixture(
                "combined-around-unknown-signed.inner.eml",
            ))),
        ),
        // Signed only: not read here, shown as it came, never "cannot decrypt".
        (
            "inline-signed-only.eml",
            status(Encryption::None, Signature::Unreadable, Whole),
            Shows::Any(ContentKind::Text),
        ),
    ];
    for (name, want, shows) in &protected_rows {
        let opened = open_as_alice(name, FROM, &[]).unwrap_or_else(|| panic!("{name}: not opened"));
        assert_eq!(&opened.status, want, "{name}");
        check(name, &opened, shows);
    }
    // Not the message's own protection, or no signature to check: shown as a plain message.
    let plain = [
        "encrypted-in-mixed-efail.eml",
        "forwarded-ciphertext.eml",
        "signed-wrong-protocol.eml",
        "signed-no-signature.eml",
        "inline-encrypted-partial.eml",
    ];
    for name in plain {
        assert!(open_as_alice(name, FROM, &[]).is_none(), "{name}");
    }
    // Checked in its own test.
    let elsewhere = ["signed-by-impostor.eml"];
    // A new fixture needs a row.
    let dir = format!("{}/../../../tests/fixtures/pgp", env!("CARGO_MANIFEST_DIR"));
    for entry in std::fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if name.ends_with(".eml") && !name.contains(".inner.") {
            assert!(
                protected_rows.iter().any(|(n, _, _)| *n == name)
                    || plain.contains(&name.as_str())
                    || elsewhere.contains(&name.as_str()),
                "{name} has no row"
            );
        }
    }
}

/// The signed impostor message, by a key with alice's user id that isn't on file, while hers is:
/// it checks, but it's never the sender's (spec amendment).
#[test]
fn a_key_claiming_the_senders_address_is_not_the_senders() {
    let mallory = public("mallory-claims-alice.pub.asc");
    let unknown = open_as_alice("signed-by-impostor.eml", FROM, &[]).unwrap();
    assert!(
        matches!(
            unknown.status.signature,
            Signature::UnknownKey { key_id: Some(_) }
        ),
        "{:?}",
        unknown.status
    );
    let opened = open_as_alice("signed-by-impostor.eml", FROM, &[&mallory]).unwrap();
    match opened.status.signature {
        Signature::Valid {
            fingerprint,
            binding,
        } => {
            assert_ne!(fingerprint, ALICE);
            assert_eq!(binding, Binding::NotOnFileForSender);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_valid_signature_from_someone_else_is_not_the_senders() {
    for from in ["bob@example.org", "", "Alice Example"] {
        let opened = open_as_alice("signed.eml", from, &[]).unwrap();
        assert_eq!(
            opened.status.signature,
            Signature::Valid {
                fingerprint: ALICE.into(),
                binding: Binding::NotOnFileForSender,
            },
            "{from:?}"
        );
    }
    // The address compares without case or surrounding space.
    let opened = open_as_alice("signed.eml", " Alice@EXAMPLE.org ", &[]).unwrap();
    assert_eq!(opened.status.signature, valid_on_file());
}

/// Signed messages never ask for the secret keys (no screen-lock prompt); encrypted ones ask once.
#[test]
fn secret_keys_are_asked_for_only_to_decrypt() {
    let alice = public("alice.pub.asc");
    let keys = [PublicKey {
        key: &alice,
        on_file: true,
    }];
    let asked = Cell::new(0);
    let mut secrets = || {
        asked.set(asked.get() + 1);
        Secrets {
            keys: vec![alice_secret()],
            missing: None,
        }
    };
    open_protected(&fixture("signed.eml"), FROM, &keys, &mut secrets).unwrap();
    open_protected(&fixture("inline-signed.eml"), FROM, &keys, &mut secrets).unwrap();
    // A PGP MESSAGE block that's only signed, or that isn't OpenPGP at all.
    let only_signed = open_protected(
        &fixture("inline-signed-only.eml"),
        FROM,
        &keys,
        &mut secrets,
    )
    .unwrap();
    assert_eq!(only_signed.status.encryption, Encryption::None);
    let garbage = open_protected(GARBAGE_BLOCK, FROM, &keys, &mut secrets).unwrap();
    assert_eq!(
        garbage.status.encryption,
        Encryption::CannotDecrypt(CannotDecrypt::Malformed)
    );
    assert_eq!(asked.get(), 0);
    open_protected(
        &fixture("signed-then-encrypted.eml"),
        FROM,
        &keys,
        &mut secrets,
    )
    .unwrap();
    assert_eq!(asked.get(), 1);
}

const GARBAGE_BLOCK: &[u8] = b"From: alice@example.org\r\nContent-Type: text/plain\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n\r\nbm90IG9wZW5wZ3A=\r\n-----END PGP MESSAGE-----\r\n";

/// A cleartext-signed text whose signature can't be read isn't encrypted: its text is still shown.
#[test]
fn an_unreadable_cleartext_signature_keeps_the_text() {
    let raw = b"From: alice@example.org\r\nContent-Type: text/plain\r\n\r\n-----BEGIN PGP SIGNED MESSAGE-----\r\nHash: SHA256\r\n\r\nStill readable.\r\n-----BEGIN PGP SIGNATURE-----\r\n\r\nbm90IGEgc2lnbmF0dXJl\r\n-----END PGP SIGNATURE-----\r\n";
    let alice = public("alice.pub.asc");
    let keys = [PublicKey {
        key: &alice,
        on_file: true,
    }];
    let mut secrets = || panic!("nothing to decrypt");
    let opened = open_protected(raw, FROM, &keys, &mut secrets).unwrap();
    assert_eq!(
        opened.status,
        status(Encryption::None, Signature::Unreadable, Coverage::Whole)
    );
    let content = opened.content.unwrap();
    assert_eq!(content.kind, ContentKind::Text);
    assert!(content
        .bytes
        .windows(b"Still readable.".len())
        .any(|w| w == b"Still readable."));
}

/// Tricky input 9: the platform key is gone. Encrypted mail says so; signatures still check.
#[test]
fn unavailable_keys_still_verify_signatures() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();

    let opened = pgp::open_stored(&store, &kw, &fixture("encrypted.eml"), FROM)
        .unwrap()
        .unwrap();
    assert_eq!(opened.status.encryption, Encryption::Decrypted);
    check(
        "encrypted.eml",
        &opened,
        &Shows::Entity(fixture("encrypted.inner.eml")),
    );

    kw.remove_key(WrapPolicy::Plain);
    let opened = pgp::open_stored(&store, &kw, &fixture("encrypted.eml"), FROM)
        .unwrap()
        .unwrap();
    assert_eq!(
        opened.status.encryption,
        Encryption::CannotDecrypt(CannotDecrypt::KeysUnavailable)
    );
    assert!(opened.content.is_none());
    let opened = pgp::open_stored(&store, &kw, &fixture("signed.eml"), FROM)
        .unwrap()
        .unwrap();
    assert_eq!(opened.status.signature, valid_on_file());
    // A message encrypted to someone else still says it's not for these keys... as unavailable,
    // since the user's own keys can't be tried.
    let opened = pgp::open_stored(&store, &kw, &fixture("encrypted-other-key.eml"), FROM)
        .unwrap()
        .unwrap();
    assert_eq!(
        opened.status.encryption,
        Encryption::CannotDecrypt(CannotDecrypt::KeysUnavailable)
    );
}

/// The decryption-oracle rule (spec amendment): an attacker wraps someone's old ciphertext in a
/// message of their own, beside their own text or inside a forward. It isn't opened, and the
/// secret keys aren't even asked for.
#[test]
fn wrapped_old_ciphertext_is_not_decrypted() {
    let alice = public("alice.pub.asc");
    let keys = [PublicKey {
        key: &alice,
        on_file: true,
    }];
    let asked = Cell::new(false);
    let mut secrets = || {
        asked.set(true);
        Secrets {
            keys: vec![alice_secret()],
            missing: None,
        }
    };
    for name in ["encrypted-in-mixed-efail.eml", "forwarded-ciphertext.eml"] {
        assert!(open_protected(&fixture(name), FROM, &keys, &mut secrets).is_none());
    }
    assert!(!asked.get());
}

#[test]
fn a_message_that_is_not_protected_is_left_alone() {
    let mut secrets = || panic!("asked for secrets");
    for raw in [
        &b"From: a@example.org\r\nSubject: hi\r\n\r\nhello\r\n"[..],
        b"",
        b"\xff\xfe not mail",
    ] {
        assert!(open_protected(raw, FROM, &[], &mut secrets).is_none());
    }
}
