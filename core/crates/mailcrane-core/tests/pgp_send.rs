//! Signing and encrypting outgoing mail with the stored keys (#527), read back with the reader
//! from #526 as each recipient and as the sender. Every identity is on example.org.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mailcrane_core::pgp::{
    self, open_protected, Binding, Encryption, Opened, ProtectError, Protected, PublicKey, Secrets,
    Security, Signature,
};
use mailcrane_core::secret_at_rest::WrapPolicy;
use mailcrane_mime::protected::{self, Protection};
use mailcrane_mime::{Address, OutgoingMessage};
use mailcrane_pgp::SecretKeyMaterial;
use mailcrane_store::Store;
use mailcrane_testkit::MemoryKeyWrap;

const NOW: i64 = 1_800_000_000;
const CANARY: &str = "CANARY-527-plaintext";

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn alice_secret() -> SecretKeyMaterial {
    let key = mailcrane_pgp::parse_keys(&fixture("alice.sec.asc"))
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    mailcrane_pgp::unlock(key, None).unwrap()
}

/// A second copy of a secret key, for reading as its holder (the type has no `Clone`).
fn dup(secret: &SecretKeyMaterial) -> SecretKeyMaterial {
    SecretKeyMaterial::from_unwrapped(zeroize::Zeroizing::new(secret.expose().to_vec())).unwrap()
}

fn addr(email: &str) -> Address {
    Address {
        name: None,
        email: email.to_owned(),
    }
}

fn draft(to: &[&str], bcc: &[&str]) -> OutgoingMessage {
    OutgoingMessage {
        from: Address {
            name: Some("Alice Example".into()),
            email: "alice@example.org".into(),
        },
        to: to.iter().map(|a| addr(a)).collect(),
        bcc: bcc.iter().map(|a| addr(a)).collect(),
        subject: "Plans".into(),
        body_text: format!("Hello,\n{CANARY}\nFrom Alice\n.\n"),
        ..OutgoingMessage::default()
    }
}

/// A store with alice's own key (secret, wrapped) and the public keys of `others`, which are
/// generated here and returned with their secrets so the test can read as them.
struct World {
    _dir: tempfile::TempDir,
    store: Store,
    kw: MemoryKeyWrap,
    others: Vec<SecretKeyMaterial>,
}

fn world(others: &[&str]) -> World {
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
    let others = others
        .iter()
        .map(|uid| {
            let secret = mailcrane_pgp::generate(uid).unwrap();
            let public = secret.public_key_bytes().unwrap();
            pgp::import(&store, &kw, &public, None, None, WrapPolicy::Plain, NOW).unwrap();
            secret
        })
        .collect();
    World {
        _dir: dir,
        store,
        kw,
        others,
    }
}

fn protect(w: &World, d: &OutgoingMessage, security: Security) -> Result<Protected, ProtectError> {
    pgp::protect(&w.store, &w.kw, d, security, NOW).map(|p| p.unwrap())
}

const BOTH: Security = Security {
    sign: true,
    encrypt: true,
};

/// Opens `raw` as the holder of `secret`, with alice's public key on file.
fn open_as(raw: &[u8], secret: SecretKeyMaterial) -> Opened {
    let alice = alice_secret().public_key_bytes().unwrap();
    let keys = [PublicKey {
        key: &alice,
        on_file: true,
    }];
    let mut slot = Some(secret);
    let mut secrets = || Secrets {
        keys: slot.take().into_iter().collect(),
        missing: None,
    };
    open_protected(raw, "alice@example.org", &keys, &mut secrets).unwrap()
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

fn valid_alice() -> Signature {
    Signature::Valid {
        fingerprint: alice_secret().info().fingerprint.clone(),
        binding: Binding::OnFileForSender,
    }
}

fn ciphertext(raw: &[u8]) -> Vec<u8> {
    match protected::protection(raw).unwrap() {
        Protection::Encrypted(e) => e.ciphertext,
        other => panic!("not encrypted: {other:?}"),
    }
}

/// The key ids a copy names, which anyone holding it can read.
fn key_ids(raw: &[u8]) -> Vec<String> {
    mailcrane_pgp::recipient_key_ids(&ciphertext(raw)).unwrap()
}

#[test]
fn the_recipient_and_the_sender_read_it_signed_by_the_sender() {
    let w = world(&["Grace Example <grace@example.org>"]);
    let p = protect(&w, &draft(&["grace@example.org"], &[]), BOTH).unwrap();
    assert!(p.bcc.is_empty());
    assert!(!contains(&p.main, CANARY), "plaintext on the wire");
    assert!(contains(&p.main, "Subject: Plans"));
    assert!(contains(
        &p.main,
        "Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\";"
    ));
    for reader in [dup(&w.others[0]), alice_secret()] {
        let opened = open_as(&p.main, reader);
        assert_eq!(opened.status.encryption, Encryption::Decrypted);
        assert_eq!(opened.status.signature, valid_alice());
        let content = opened.content.unwrap();
        assert!(contains(&content.bytes, CANARY));
        // The inner entity is 7-bit quoted-printable, with "From " and "." escaped.
        assert!(contains(&content.bytes, "=46rom Alice"));
        assert!(contains(&content.bytes, "\r\n=2E\r\n"));
    }
}

#[test]
fn the_sent_copy_opens_with_the_stored_keys() {
    let w = world(&["Grace Example <grace@example.org>"]);
    let p = protect(&w, &draft(&["grace@example.org"], &[]), BOTH).unwrap();
    let opened = pgp::open_stored(&w.store, &w.kw, &p.main, "alice@example.org")
        .unwrap()
        .unwrap();
    assert_eq!(opened.status.encryption, Encryption::Decrypted);
    assert_eq!(opened.status.signature, valid_alice());
}

#[test]
fn encrypted_without_signing_has_no_signature_and_needs_no_unwrap() {
    let w = world(&["Grace Example <grace@example.org>"]);
    // The platform key is gone: encrypting to public keys still works.
    w.kw.remove_key(WrapPolicy::Plain);
    let security = Security {
        sign: false,
        encrypt: true,
    };
    let p = protect(&w, &draft(&["grace@example.org"], &[]), security).unwrap();
    let opened = open_as(&p.main, dup(&w.others[0]));
    assert_eq!(opened.status.encryption, Encryption::Decrypted);
    assert_eq!(opened.status.signature, Signature::None);
    // Signing does need it.
    assert!(matches!(
        protect(&w, &draft(&["grace@example.org"], &[]), BOTH),
        Err(ProtectError::Pgp(pgp::PgpError::KeysUnavailable))
    ));
}

#[test]
fn signed_only_is_multipart_signed_and_verifies_for_the_sender() {
    let w = world(&[]);
    let security = Security {
        sign: true,
        encrypt: false,
    };
    // Nobody needs a key on file to get a signed message.
    let p = protect(
        &w,
        &draft(&["nokey@example.net"], &["hidden@example.net"]),
        security,
    )
    .unwrap();
    assert!(p.bcc.is_empty());
    assert!(contains(&p.main, "micalg=pgp-sha256;"));
    assert!(!contains(&p.main, "hidden@example.net"));
    let opened = open_as(&p.main, alice_secret());
    assert_eq!(opened.status.encryption, Encryption::None);
    assert_eq!(opened.status.signature, valid_alice());
}

#[test]
fn neither_asked_is_none() {
    let w = world(&[]);
    let plain = pgp::protect(
        &w.store,
        &w.kw,
        &draft(&["x@example.net"], &[]),
        Security::default(),
        NOW,
    )
    .unwrap();
    assert!(plain.is_none());
}

/// Tricky input: a Bcc recipient's key id must not be on the To/Cc copy, and each Bcc recipient
/// gets a copy for them and the sender only, with the same Message-ID and no Bcc header.
#[test]
fn bcc_recipients_get_their_own_copy_and_are_not_named_on_the_main_one() {
    let w = world(&[
        "Grace Example <grace@example.org>",
        "Heidi Example <heidi@example.org>",
        "Ivan Example <ivan@example.org>",
    ]);
    let (grace, heidi, ivan) = (&w.others[0], &w.others[1], &w.others[2]);
    let d = draft(
        &["grace@example.org"],
        &["heidi@example.org", "Ivan@Example.org", "GRACE@example.org"],
    );
    let p = protect(&w, &d, BOTH).unwrap();

    // Grace is in To already: no second copy for her.
    let addresses: Vec<&str> = p.bcc.iter().map(|c| c.address.as_str()).collect();
    assert_eq!(addresses, ["heidi@example.org", "Ivan@Example.org"]);

    let main_ids = key_ids(&p.main);
    assert_eq!(main_ids.len(), 2, "grace and alice: {main_ids:?}");
    let heidi_ids = key_ids(&p.bcc[0].raw);
    let ivan_ids = key_ids(&p.bcc[1].raw);
    assert_eq!(heidi_ids.len(), 2);
    assert_eq!(ivan_ids.len(), 2);
    // Alice's id is on every copy; heidi's and ivan's only on their own.
    let alice_id: Vec<&String> = main_ids
        .iter()
        .filter(|id| heidi_ids.contains(id))
        .collect();
    assert_eq!(alice_id.len(), 1);
    for id in heidi_ids.iter().chain(&ivan_ids) {
        if id != alice_id[0] {
            assert!(!main_ids.contains(id), "a Bcc key id is on the main copy");
        }
    }
    assert!(!heidi_ids
        .iter()
        .any(|id| id != alice_id[0] && ivan_ids.contains(id)));

    let message_id = |raw: &[u8]| {
        mailcrane_mime::parse_message(raw)
            .unwrap()
            .message_id
            .unwrap()
    };
    for copy in &p.bcc {
        assert_eq!(message_id(&copy.raw), message_id(&p.main));
        assert!(!contains(&copy.raw, "heidi@example.org"));
        assert!(!contains(&copy.raw.to_ascii_lowercase(), "\r\nbcc:"));
    }
    assert!(!contains(&p.main, "heidi@example.org"));

    // Each copy opens for its recipient and not for the others.
    assert_eq!(
        open_as(&p.bcc[0].raw, dup(heidi)).status.encryption,
        Encryption::Decrypted
    );
    assert_eq!(
        open_as(&p.bcc[1].raw, dup(ivan)).status.encryption,
        Encryption::Decrypted
    );
    assert_ne!(
        open_as(&p.main, dup(heidi)).status.encryption,
        Encryption::Decrypted
    );
    assert_ne!(
        open_as(&p.bcc[0].raw, dup(grace)).status.encryption,
        Encryption::Decrypted
    );
}

/// Tricky input: one recipient without a key blocks the send and is named, once, as given.
#[test]
fn a_recipient_without_a_usable_key_is_named() {
    let w = world(&["Grace Example <grace@example.org>"]);
    pgp::import(
        &w.store,
        &w.kw,
        &fixture("erin-revoked.pub.asc"),
        None,
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    pgp::import(
        &w.store,
        &w.kw,
        &fixture("carol-sign-only.pub.asc"),
        None,
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    let d = draft(
        &["Grace@EXAMPLE.org", "erin@example.org", "carol@example.org"],
        &["nobody@example.net", "NOBODY@example.net"],
    );
    match protect(&w, &d, BOTH) {
        Err(ProtectError::MissingKeys { addresses }) => assert_eq!(
            addresses,
            [
                "erin@example.org",
                "carol@example.org",
                "nobody@example.net"
            ]
        ),
        other => panic!("{other:?}"),
    }
}

/// Missing keys are reported before the signing key is unwrapped, so the user isn't asked for
/// the screen lock for a send that can't happen.
#[test]
fn missing_keys_are_found_before_anything_is_unwrapped() {
    let w = world(&[]);
    w.kw.remove_key(WrapPolicy::Plain);
    match protect(&w, &draft(&["nobody@example.net"], &[]), BOTH) {
        Err(ProtectError::MissingKeys { addresses }) => {
            assert_eq!(addresses, ["nobody@example.net"]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_user_id_that_only_contains_the_address_does_not_match() {
    let w = world(&["Mallory <grace@example.org.evil.example>"]);
    match protect(&w, &draft(&["grace@example.org"], &[]), BOTH) {
        Err(ProtectError::MissingKeys { addresses }) => {
            assert_eq!(addresses, ["grace@example.org"]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn without_an_own_key_for_the_sender_nothing_is_sent() {
    let w = world(&["Grace Example <grace@example.org>"]);
    let mut d = draft(&["grace@example.org"], &[]);
    d.from = addr("someone-else@example.org");
    assert!(matches!(protect(&w, &d, BOTH), Err(ProtectError::NoOwnKey)));
    assert!(matches!(
        protect(
            &w,
            &d,
            Security {
                sign: false,
                encrypt: true
            }
        ),
        Err(ProtectError::NoOwnKey)
    ));
}

#[test]
fn the_newest_usable_key_for_an_address_is_used() {
    let w = world(&[
        "Grace Old <grace@example.org>",
        "Grace New <grace@example.org>",
    ]);
    let keys = pgp::encryption_keys(&w.store, &["grace@example.org"], NOW).unwrap();
    assert!(keys.missing.is_empty());
    let chosen = mailcrane_pgp::public_key_info(&keys.found[0].1).unwrap();
    let newest = w
        .others
        .iter()
        .map(|s| s.info().clone())
        .max_by_key(|i| (i.created_at, i.fingerprint.clone()))
        .unwrap();
    assert_eq!(chosen.fingerprint, newest.fingerprint);
}

#[test]
fn debug_output_names_no_address_and_no_content() {
    let w = world(&[
        "Grace Example <grace@example.org>",
        "Heidi Example <heidi@example.org>",
    ]);
    let p = protect(
        &w,
        &draft(&["grace@example.org"], &["heidi@example.org"]),
        BOTH,
    )
    .unwrap();
    let shown = format!("{p:?} {:?}", p.bcc);
    assert!(!shown.contains("example.org"), "{shown}");
    assert!(!shown.contains(CANARY));
}
