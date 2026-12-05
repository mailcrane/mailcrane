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
use mailcrane_store::{AccountId, NewAccount, Security as TlsSecurity, Store};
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
    /// alice's account, whose Autocrypt peers are the second source of keys (#528).
    account: AccountId,
    others: Vec<SecretKeyMaterial>,
}

fn world(others: &[&str]) -> World {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice Example".into(),
            email: "alice@example.org".into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: TlsSecurity::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: TlsSecurity::Tls,
            username: "alice".into(),
        })
        .unwrap();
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
        account,
        others,
    }
}

fn protect(w: &World, d: &OutgoingMessage, security: Security) -> Result<Protected, ProtectError> {
    pgp::protect(&w.store, &w.kw, w.account, d, security, NOW).map(|p| p.unwrap())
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
    let mut secrets = |_: &pgp::Recipients| Secrets {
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
        w.account,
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
    // No account to fall back to either (#1661): no own key at all.
    let unknown = AccountId(w.account.0 + 1000);
    let protect = |security| pgp::protect(&w.store, &w.kw, unknown, &d, security, NOW);
    assert!(matches!(protect(BOTH), Err(ProtectError::NoOwnKey)));
    assert!(matches!(
        protect(Security {
            sign: false,
            encrypt: true
        }),
        Err(ProtectError::NoOwnKey)
    ));
    assert!(matches!(
        pgp::encrypt_to_self(&w.store, unknown, &d, NOW),
        Err(ProtectError::NoOwnKey)
    ));
}

/// #1677 decision (#1675 review, finding 2): signing as an identity alias
/// with no key of its own is refused with its own error, signed only or
/// signed and encrypted: the account's signature would tie the alias to the
/// account's address. The account's own address, in any case, still signs.
#[test]
fn signing_as_an_alias_without_a_key_is_refused() {
    let w = world(&["Grace Example <grace@example.org>"]);
    let mut d = draft(&["grace@example.org"], &[]);
    d.from = addr("Admin@Example.org");
    let sign = Security {
        sign: true,
        encrypt: false,
    };
    // Not an identity the server lists: simply no key (#1675 self-review).
    for security in [sign, BOTH] {
        match protect(&w, &d, security) {
            Err(ProtectError::NoOwnKey) => {}
            other => panic!("{other:?}"),
        }
    }
    let identity = |id: &str, email: &str| mailcrane_store::StoredIdentity {
        identity_id: id.into(),
        email: email.into(),
        ..Default::default()
    };
    let list = vec![
        identity("id-1", "alice@example.org"),
        identity("id-admin", "admin@example.org"),
    ];
    w.store
        .apply_jmap_identities(
            w.account,
            &mailcrane_store::IdentityChange::Full(list),
            "s1",
        )
        .unwrap();
    for security in [sign, BOTH] {
        match protect(&w, &d, security) {
            Err(ProtectError::NoKeyForAlias) => {}
            other => panic!("{other:?}"),
        }
    }
    let mut own = draft(&["grace@example.org"], &[]);
    own.from = addr("ALICE@example.org");
    protect(&w, &own, sign).unwrap();
}

/// #1661 review: sent from an identity alias with no key of its own, the
/// message is encrypted to the account's key too (#1677: encryption is
/// unchanged), so an encrypted reply that defaults to the alias can still be
/// sent unsigned and its Sent copy read.
#[test]
fn an_identity_alias_without_a_key_encrypts_to_the_accounts() {
    let w = world(&["Grace Example <grace@example.org>"]);
    let mut d = draft(&["grace@example.org"], &[]);
    d.from = addr("admin@example.org");
    let encrypt = Security {
        sign: false,
        encrypt: true,
    };
    let p = protect(&w, &d, encrypt).unwrap();
    for reader in [dup(&w.others[0]), alice_secret()] {
        let opened = open_as(&p.main, reader);
        assert_eq!(opened.status.encryption, Encryption::Decrypted);
    }
    // #1675 review: but no Autocrypt header, whose addr must be From
    // (Level 1) and would name the account's address. From the account's
    // own address, it has one.
    let autocrypt = |raw: &[u8]| {
        mailcrane_mime::autocrypt::autocrypt_fields(raw)
            .unwrap()
            .autocrypt
    };
    assert!(autocrypt(&p.main).is_empty());
    let own = protect(&w, &draft(&["grace@example.org"], &[]), BOTH).unwrap();
    assert_eq!(autocrypt(&own.main).len(), 1);
    let copy = pgp::encrypt_to_self(&w.store, w.account, &d, NOW).unwrap();
    let opened = open_as(&copy, alice_secret());
    assert_eq!(opened.status.encryption, Encryption::Decrypted);
}

/// A v4 Ed25519 key with a Cv25519 encryption subkey, both made at `created` (Unix seconds),
/// with `uids` (the first primary), as the unwrapped bytes the store hands back.
fn key_at(uids: &[&str], created: u32) -> SecretKeyMaterial {
    use ::pgp::composed::{EncryptionCaps, KeyType, SecretKeyParamsBuilder, SubkeyParamsBuilder};
    use ::pgp::ser::Serialize;
    let at = ::pgp::types::Timestamp::from_secs(created);
    let mut encrypt = SubkeyParamsBuilder::default();
    encrypt
        .key_type(KeyType::ECDH(
            ::pgp::crypto::ecc_curve::ECCCurve::Curve25519Legacy,
        ))
        .can_encrypt(EncryptionCaps::All)
        .created_at(at);
    let mut params = SecretKeyParamsBuilder::default();
    params
        .key_type(KeyType::Ed25519Legacy)
        .can_certify(true)
        .can_sign(true)
        .primary_user_id(uids[0].to_owned())
        .user_ids(uids[1..].iter().map(|u| (*u).to_owned()).collect())
        .created_at(at)
        .subkeys(vec![encrypt.build().unwrap()]);
    let key = params.build().unwrap().generate(rand::rngs::OsRng).unwrap();
    SecretKeyMaterial::from_unwrapped(zeroize::Zeroizing::new(key.to_bytes().unwrap())).unwrap()
}

/// Puts the public part of `secret` on file.
fn import_public(w: &World, secret: &SecretKeyMaterial) {
    let public = secret.public_key_bytes().unwrap();
    pgp::import(&w.store, &w.kw, &public, None, None, WrapPolicy::Plain, NOW).unwrap();
}

/// The fingerprint of the key [`pgp::encryption_keys`] picks for `address`.
fn chosen(w: &World, address: &str) -> String {
    let keys = pgp::encryption_keys(&w.store, w.account, &[address], NOW).unwrap();
    assert!(keys.missing.is_empty(), "{address}");
    mailcrane_pgp::public_key_info(&keys.found[0].1)
        .unwrap()
        .fingerprint
}

/// Creation time decides, not the fingerprint: the newer key's fingerprint sorts lower, so a
/// pick by fingerprint alone would take the older one.
#[test]
fn the_newest_usable_key_for_an_address_is_used() {
    let w = world(&[]);
    let old = key_at(&["Grace Old <grace@example.org>"], 1_600_000_000);
    let new = loop {
        let candidate = key_at(&["Grace New <grace@example.org>"], 1_700_000_000);
        if candidate.info().fingerprint < old.info().fingerprint {
            break candidate;
        }
    };
    // Imported newest first, so the order on file doesn't decide either.
    import_public(&w, &new);
    import_public(&w, &old);
    assert_eq!(chosen(&w, "grace@example.org"), new.info().fingerprint);
}

/// Tricky input: an expired key that is newer than a valid one for the same address is passed
/// over, and the message goes to the valid key.
#[test]
fn an_expired_key_is_passed_over_for_an_older_valid_one() {
    let w = world(&[]);
    pgp::import(
        &w.store,
        &w.kw,
        &fixture("dave-expired.pub.asc"),
        None,
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    // Dave's expired key was made on 1 Jan 2020; this one in 2017.
    let valid = key_at(&["Dave Example <dave@example.org>"], 1_500_000_000);
    import_public(&w, &valid);
    assert_eq!(chosen(&w, "dave@example.org"), valid.info().fingerprint);
    let p = protect(&w, &draft(&["dave@example.org"], &[]), BOTH).unwrap();
    let opened = open_as(&p.main, valid);
    assert_eq!(opened.status.encryption, Encryption::Decrypted);
    assert_eq!(opened.status.signature, valid_alice());
}

/// Tricky input: a key found by its second user id.
#[test]
fn a_key_is_found_by_any_of_its_user_ids() {
    let w = world(&[]);
    let zed = key_at(
        &[
            "Zed Example <zed@example.org>",
            "Zed at work <Zed@Work.example.org>",
        ],
        1_700_000_000,
    );
    import_public(&w, &zed);
    assert_eq!(chosen(&w, "zed@work.example.org"), zed.info().fingerprint);
    assert_eq!(chosen(&w, "zed@example.org"), zed.info().fingerprint);
    let p = protect(&w, &draft(&["zed@work.example.org"], &[]), BOTH).unwrap();
    assert_eq!(
        open_as(&p.main, zed).status.encryption,
        Encryption::Decrypted
    );
}

/// Tricky input: UTF-8 text with trailing spaces and tabs, signed only, still verifies (RFC
/// 3156 §3: the signed entity is quoted-printable, so no relay can strip the trailing white
/// space), and comes back as written.
#[test]
fn utf8_with_trailing_white_space_signed_only_verifies() {
    let w = world(&[]);
    let mut d = draft(&["nokey@example.net"], &[]);
    d.body_text = format!("Grüße aus Köln  \n{CANARY}\t\nline with ✉ \n");
    let p = protect(
        &w,
        &d,
        Security {
            sign: true,
            encrypt: false,
        },
    )
    .unwrap();
    assert!(p.main.is_ascii(), "the signed message is 7-bit");
    let opened = open_as(&p.main, alice_secret());
    assert_eq!(opened.status.signature, valid_alice());
    let parsed = mailcrane_mime::parse_message(&opened.content.unwrap().bytes).unwrap();
    let text = parsed.text_plain.unwrap();
    assert!(text.contains("Grüße aus Köln  \r\n") || text.contains("Grüße aus Köln  \n"));
    assert!(text.contains(&format!("{CANARY}\t")));
}

/// Tricky input: attachments and rich text inside the protection, signed and encrypted, and
/// signed only.
#[test]
fn attachments_and_rich_text_are_inside_the_protection() {
    use mailcrane_mime::richtext::{Block, RichDoc, Span};
    let w = world(&["Grace Example <grace@example.org>"]);
    let mut d = draft(&["grace@example.org"], &[]);
    d.rich = Some(RichDoc {
        blocks: vec![Block::Paragraph(vec![Span {
            text: format!("Rich {CANARY}"),
            bold: true,
            ..Span::default()
        }])],
    });
    let file: Vec<u8> = (0..=255u8).cycle().take(5000).collect();
    d.attachments = vec![mailcrane_mime::OutgoingAttachment {
        filename: "plan-ä.bin".into(),
        mime_type: "application/octet-stream".into(),
        bytes: file.clone(),
    }];

    let both = protect(&w, &d, BOTH).unwrap();
    assert!(!contains(&both.main, CANARY));
    assert!(
        !contains(&both.main, "plan-"),
        "the file name is encrypted too"
    );
    let signed = protect(
        &w,
        &d,
        Security {
            sign: true,
            encrypt: false,
        },
    )
    .unwrap();
    assert!(signed.main.is_ascii());

    for (raw, reader) in [
        (&both.main, dup(&w.others[0])),
        (&signed.main, alice_secret()),
    ] {
        let opened = open_as(raw, reader);
        assert_eq!(opened.status.signature, valid_alice());
        let content = opened.content.unwrap().bytes;
        let parsed = mailcrane_mime::parse_message(&content).unwrap();
        assert!(parsed
            .text_html
            .unwrap()
            .as_unsanitised_str()
            .contains("Rich CANARY-527"));
        let files = mailcrane_mime::attachments_of(&content).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].bytes, file);
    }
}

/// A large message to many Bcc recipients is refused before anything is encrypted or unwrapped,
/// rather than held in memory once per recipient.
#[test]
fn too_many_large_copies_are_refused_before_encrypting() {
    let bcc: Vec<String> = (0..9).map(|i| format!("bcc{i}@example.org")).collect();
    let uids: Vec<String> = bcc.iter().map(|a| format!("Bcc Example <{a}>")).collect();
    let w = world(&uids.iter().map(String::as_str).collect::<Vec<_>>());
    w.kw.remove_key(WrapPolicy::Plain);
    let mut d = draft(
        &["alice@example.org"],
        &bcc.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    d.attachments = vec![mailcrane_mime::OutgoingAttachment {
        filename: "big.bin".into(),
        mime_type: "application/octet-stream".into(),
        bytes: vec![0x5a; 10 * 1024 * 1024],
    }];
    match protect(&w, &d, BOTH) {
        Err(ProtectError::TooLarge { max }) => assert_eq!(max, pgp::MAX_PROTECTED_BYTES),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_message_over_the_encrypt_limit_is_refused_before_the_unwrap() {
    // Under the copies' cap, over what `encrypt` takes: refused before the screen lock, not after.
    let w = world(&["Grace Example <grace@example.org>"]);
    w.kw.remove_key(WrapPolicy::Plain);
    let mut d = draft(&["grace@example.org"], &[]);
    d.attachments = vec![mailcrane_mime::OutgoingAttachment {
        filename: "big.bin".into(),
        mime_type: "application/octet-stream".into(),
        bytes: vec![0x5a; 18 * 1024 * 1024],
    }];
    match protect(&w, &d, BOTH) {
        Err(ProtectError::Compose(mailcrane_pgp::ComposeError::TooLarge { max })) => {
            assert_eq!(max, mailcrane_pgp::MAX_ENCRYPT_BYTES)
        }
        other => panic!("{other:?}"),
    }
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
