//! Sending with S/MIME (#668): what `smime::protect` builds for a message from alice (the RSA
//! `.p12` fixture, imported into the test key operations) to her correspondents' certificates,
//! which recipients it refuses, the Bcc copies, the sender's own PKCS #1 v1.5 RecipientInfo,
//! `choose_scheme`'s truth table, and the outbox path. Every identity is on example.org; the
//! fixtures are `tests/fixtures/smime/`. Opening what is sent end to end is #2423's.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use base64::Engine as _;
use mailcrane_core::compose::{ComposeDraft, ComposeSecurity, Scheme, SendError};
use mailcrane_core::outbox::enqueue_protected_with;
use mailcrane_core::pgp::autocrypt::Recommendation;
use mailcrane_core::pgp::Security as Wanted;
use mailcrane_core::smime::open::{open_protected, SmimeKeys};
use mailcrane_core::smime::{self, ChoiceReason, SchemeChoice, SmimeKeyOps, SmimeProtectError};
use mailcrane_mime::{Address, OutgoingMessage};
use mailcrane_smime::test_ops::{TestChainValidator, TestKeyOps};
use mailcrane_smime::{
    parse_content_info, ChainStatus, CmsContent, CmsIdentifier, EnvelopedSummary, KeyTransport,
    OwnKey, RecipientSummary, SmimeKeyStore,
};
use mailcrane_store::{AccountId, NewAccount, Security, Store};
use mailcrane_testkit::MemoryKeyWrap;

const PASSWORD: &str = "fixture-password";
const NOW: i64 = 1_800_000_000;
const ALICE: &str = "alice@example.org";
const CANARY: &str = "CANARY-668-smime-plaintext";
const RSA_ENCRYPTION: &str = "1.2.840.113549.1.1.1";
const RSAES_OAEP: &str = "1.2.840.113549.1.1.7";
const AES256_CBC: &str = "2.16.840.1.101.3.4.1.42";

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/smime")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn tlv(tag: u8, contents: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match contents.len() {
        n if n < 0x80 => out.push(n as u8),
        n => {
            out.push(0x81);
            out.push(n as u8);
        }
    }
    out.extend_from_slice(contents);
    out
}

fn seq(parts: &[&[u8]]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}

/// SMIMECapabilities advertising AES-256-GCM and/or RSAES-OAEP with SHA-256 (RFC 8551 §2.5.2,
/// RFC 4055 §4.1).
fn capabilities(gcm: bool, oaep: bool) -> Vec<u8> {
    let sha256 = tlv(
        0x06,
        &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01],
    );
    let sha256_alg = seq(&[&sha256, &[0x05, 0x00]]);
    let mgf1 = tlv(
        0x06,
        &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x08],
    );
    let params = seq(&[
        &tlv(0xA0, &sha256_alg),
        &tlv(0xA1, &seq(&[&mgf1, &sha256_alg])),
    ]);
    let oaep_oid = tlv(
        0x06,
        &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x07],
    );
    let gcm_oid = tlv(
        0x06,
        &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2E],
    );
    let mut list: Vec<Vec<u8>> = Vec::new();
    if gcm {
        list.push(seq(&[&gcm_oid]));
    }
    if oaep {
        list.push(seq(&[&oaep_oid, &params]));
    }
    let refs: Vec<&[u8]> = list.iter().map(Vec::as_slice).collect();
    seq(&refs)
}

struct World {
    _dir: tempfile::TempDir,
    store: Store,
    keys: TestKeyOps,
    account: AccountId,
}

/// alice's account with her own certificate and key, and oscar's and heidi's certificates
/// (RSA 2048, no capabilities unless a test adds them). carol and dave (EC) and erin (RSA 1024)
/// are stored too: they can't be encrypted to.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice Example".into(),
            email: ALICE.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: ALICE.into(),
        })
        .unwrap();
    let keys = TestKeyOps::new();
    smime::import_pkcs12(
        &store,
        &keys,
        account,
        &fixture("alice-pbes2-aes.p12"),
        PASSWORD,
        NOW,
    )
    .unwrap();
    for name in ["oscar-9999", "heidi-no-usage", "carol", "dave", "erin-weak"] {
        smime::add_peer_certificate(&store, account, &fixture(&format!("{name}.der")), None, NOW)
            .unwrap();
    }
    World {
        _dir: dir,
        store,
        keys,
        account,
    }
}

fn address(email: &str) -> Address {
    Address {
        name: None,
        email: email.into(),
    }
}

fn message(to: &[&str], bcc: &[&str]) -> OutgoingMessage {
    OutgoingMessage {
        from: address(ALICE),
        to: to.iter().map(|a| address(a)).collect(),
        bcc: bcc.iter().map(|a| address(a)).collect(),
        subject: "Plans".into(),
        body_text: format!("Hello,\n{CANARY}\nFrom Alice\n"),
        ..Default::default()
    }
}

const SIGN: Wanted = Wanted {
    sign: true,
    encrypt: false,
};
const ENCRYPT: Wanted = Wanted {
    sign: false,
    encrypt: true,
};
const BOTH: Wanted = Wanted {
    sign: true,
    encrypt: true,
};

impl World {
    fn protect(
        &self,
        m: &OutgoingMessage,
        security: Wanted,
    ) -> Result<Option<mailcrane_core::pgp::Protected>, SmimeProtectError> {
        smime::protect(&self.store, &self.keys, self.account, m, security, NOW)
    }
}

/// The CMS a `application/pkcs7-mime` message carries.
fn cms_of(raw: &[u8]) -> Vec<u8> {
    let text = std::str::from_utf8(raw).unwrap();
    let (_, body) = text.split_once("\r\n\r\n").unwrap();
    let b64: String = body.split("\r\n").collect();
    base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .unwrap()
}

fn enveloped(raw: &[u8]) -> EnvelopedSummary {
    match parse_content_info(&cms_of(raw)).unwrap() {
        CmsContent::Enveloped(e) => e,
        other => panic!("not enveloped-data: {other:?}"),
    }
}

fn serial(r: &RecipientSummary) -> Vec<u8> {
    match &r.ids[..] {
        [CmsIdentifier::IssuerAndSerial { serial, .. }] => serial.clone(),
        other => panic!("{other:?}"),
    }
}

fn serial_of(name: &str) -> Vec<u8> {
    mailcrane_smime::parse_certificate(&fixture(&format!("{name}.der")))
        .unwrap()
        .serial
}

fn headers(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    text.split("\r\n\r\n").next().unwrap().to_owned()
}

#[test]
fn neither_asked_builds_nothing() {
    let w = world();
    let none = Wanted {
        sign: false,
        encrypt: false,
    };
    assert!(w
        .protect(&message(&["oscar@example.org"], &[]), none)
        .unwrap()
        .is_none());
}

#[test]
fn a_signed_message_is_multipart_signed_with_the_text_in_the_clear() {
    let w = world();
    let p = w
        .protect(&message(&["carol@example.org"], &[]), SIGN)
        .unwrap()
        .unwrap();
    let h = headers(&p.main);
    assert!(h.contains("multipart/signed"), "{h}");
    assert!(h.contains("protocol=\"application/pkcs7-signature\""));
    assert!(h.contains("micalg=sha-256"));
    assert!(String::from_utf8_lossy(&p.main).contains(CANARY));
    assert!(String::from_utf8_lossy(&p.main).contains("smime.p7s"));
    assert!(p.bcc.is_empty());
}

#[test]
fn an_encrypted_message_holds_no_plaintext_and_names_every_recipient_and_the_sender() {
    let w = world();
    let p = w
        .protect(
            &message(&["oscar@example.org", "Heidi@Example.org"], &[]),
            BOTH,
        )
        .unwrap()
        .unwrap();
    assert!(!String::from_utf8_lossy(&p.main).contains(CANARY));
    assert!(!cms_of(&p.main)
        .windows(CANARY.len())
        .any(|w| w == CANARY.as_bytes()));
    let h = headers(&p.main);
    assert!(h.contains("smime-type=enveloped-data"), "{h}");
    assert!(h.contains("Subject: Plans"));
    let e = enveloped(&p.main);
    assert_eq!(e.content_encryption_algorithm, AES256_CBC);
    let mut serials: Vec<Vec<u8>> = e.recipients.iter().map(serial).collect();
    serials.sort();
    let mut wanted = vec![
        serial_of("alice"),
        serial_of("oscar-9999"),
        serial_of("heidi-no-usage"),
    ];
    wanted.sort();
    assert_eq!(serials, wanted);
}

#[test]
fn the_senders_own_recipient_info_is_pkcs1_v15_and_her_key_unwraps_it() {
    let w = world();
    // oscar advertises OAEP: his gets it, alice's own never does.
    smime::add_peer_certificate(
        &w.store,
        w.account,
        &fixture("oscar-9999.der"),
        Some(&capabilities(false, true)),
        NOW,
    )
    .unwrap();
    let p = w
        .protect(&message(&["oscar@example.org"], &[]), ENCRYPT)
        .unwrap()
        .unwrap();
    let e = enveloped(&p.main);
    let alice = e
        .recipients
        .iter()
        .find(|r| serial(r) == serial_of("alice"))
        .unwrap();
    assert_eq!(
        alice.key_encryption_algorithm.as_deref(),
        Some(RSA_ENCRYPTION)
    );
    let oscar = e
        .recipients
        .iter()
        .find(|r| serial(r) == serial_of("oscar-9999"))
        .unwrap();
    assert_eq!(oscar.key_encryption_algorithm.as_deref(), Some(RSAES_OAEP));

    let info = mailcrane_smime::parse_certificate(&fixture("alice.der")).unwrap();
    let alias = smime::key_alias(w.account, &info.fingerprint);
    let key = w
        .keys
        .decrypt_key_transport(
            &alias,
            KeyTransport::Pkcs1v15,
            alice.encrypted_key.as_deref().unwrap(),
        )
        .unwrap();
    assert_eq!(key.len(), 32);
}

#[test]
fn gcm_is_used_only_when_every_recipient_advertises_it() {
    let w = world();
    // Stored again with capabilities: the row takes them.
    smime::add_peer_certificate(
        &w.store,
        w.account,
        &fixture("oscar-9999.der"),
        Some(&capabilities(true, true)),
        NOW,
    )
    .unwrap();
    let only_oscar = w
        .protect(&message(&["oscar@example.org"], &[]), ENCRYPT)
        .unwrap()
        .unwrap();
    assert!(headers(&only_oscar.main).contains("smime-type=authEnveloped-data"));
    assert_eq!(
        parse_content_info(&cms_of(&only_oscar.main)).unwrap(),
        CmsContent::AuthEnveloped
    );
    // heidi advertises nothing: the whole message falls back to CBC.
    let both = w
        .protect(
            &message(&["oscar@example.org", "heidi@example.org"], &[]),
            ENCRYPT,
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        enveloped(&both.main).content_encryption_algorithm,
        AES256_CBC
    );
}

#[test]
fn each_bcc_recipient_gets_a_copy_for_them_and_the_sender_only() {
    let w = world();
    let p = w
        .protect(
            &message(&["oscar@example.org"], &["heidi@example.org"]),
            BOTH,
        )
        .unwrap()
        .unwrap();
    let main: Vec<Vec<u8>> = enveloped(&p.main).recipients.iter().map(serial).collect();
    assert!(
        !main.contains(&serial_of("heidi-no-usage")),
        "Bcc named in the main copy"
    );
    assert!(!String::from_utf8_lossy(&p.main).contains("heidi"));
    assert_eq!(p.bcc.len(), 1);
    assert_eq!(p.bcc[0].address, "heidi@example.org");
    let mut copy: Vec<Vec<u8>> = enveloped(&p.bcc[0].raw)
        .recipients
        .iter()
        .map(serial)
        .collect();
    copy.sort();
    let mut wanted = vec![serial_of("alice"), serial_of("heidi-no-usage")];
    wanted.sort();
    assert_eq!(copy, wanted);
    assert!(!String::from_utf8_lossy(&p.bcc[0].raw).contains(CANARY));
}

#[test]
fn recipients_without_a_usable_certificate_are_named_once() {
    let w = world();
    let err = w
        .protect(
            &message(
                &[
                    "oscar@example.org",
                    "carol@example.org",
                    "erin@example.org",
                    "nobody@example.org",
                    "Carol@Example.org",
                ],
                &["dave@example.org"],
            ),
            ENCRYPT,
        )
        .unwrap_err();
    match err {
        SmimeProtectError::MissingCertificates { addresses } => assert_eq!(
            addresses,
            [
                "carol@example.org",
                "erin@example.org",
                "nobody@example.org",
                "dave@example.org"
            ]
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_certificate_not_valid_yet_or_expired_is_not_used() {
    let w = world();
    // Before every fixture's notBefore (1 January 2026): alice's own isn't valid either.
    let early = smime::protect(
        &w.store,
        &w.keys,
        w.account,
        &message(&["oscar@example.org"], &[]),
        ENCRYPT,
        1_700_000_000,
    )
    .unwrap_err();
    assert!(
        matches!(early, SmimeProtectError::NoOwnCertificate),
        "{early:?}"
    );
    // After 2036: only oscar's (valid to 9999) is left, and alice has none of her own.
    let late = smime::protect(
        &w.store,
        &w.keys,
        w.account,
        &message(&["oscar@example.org"], &[]),
        ENCRYPT,
        2_200_000_000,
    )
    .unwrap_err();
    assert!(
        matches!(late, SmimeProtectError::NoOwnCertificate),
        "{late:?}"
    );
}

#[test]
fn more_than_the_send_cap_is_refused_before_any_lookup() {
    let w = world();
    let many: Vec<String> = (0..=smime::MAX_SEND_RECIPIENTS)
        .map(|i| format!("user{i}@example.org"))
        .collect();
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    assert!(matches!(
        w.protect(&message(&refs, &[]), ENCRYPT).unwrap_err(),
        SmimeProtectError::TooManyRecipients { max: 100 }
    ));
}

#[test]
fn without_the_key_in_the_keystore_there_is_no_own_certificate() {
    let w = world();
    let empty = TestKeyOps::new();
    for security in [SIGN, ENCRYPT, BOTH] {
        let err = smime::protect(
            &w.store,
            &empty,
            w.account,
            &message(&["oscar@example.org"], &[]),
            security,
            NOW,
        )
        .unwrap_err();
        assert!(
            matches!(err, SmimeProtectError::NoOwnCertificate),
            "{err:?}"
        );
    }
}

/// Key ops that hold alice's key but refuse to sign, as a keystore wanting the screen lock does.
struct Locked<'a>(&'a TestKeyOps);

impl SmimeKeyOps for Locked<'_> {
    fn sign(
        &self,
        _: &str,
        _: mailcrane_smime::SignatureAlgorithm,
        _: &[u8],
    ) -> Result<Vec<u8>, smime::KeyOpsError> {
        Err(smime::KeyOpsError::AuthenticationRequired)
    }

    fn decrypt_key_transport(
        &self,
        alias: &str,
        transport: KeyTransport,
        wrapped: &[u8],
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, smime::KeyOpsError> {
        self.0.decrypt_key_transport(alias, transport, wrapped)
    }

    fn has_key(&self, alias: &str) -> bool {
        self.0.has_key(alias)
    }
}

#[test]
fn a_refused_signature_fails_the_send_and_never_sends_it_unsigned() {
    let w = world();
    let err = smime::protect(
        &w.store,
        &Locked(&w.keys),
        w.account,
        &message(&["oscar@example.org"], &[]),
        BOTH,
        NOW,
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            SmimeProtectError::KeyOps(smime::KeyOpsError::AuthenticationRequired)
        ),
        "{err:?}"
    );
}

#[test]
fn signing_from_an_address_without_a_certificate_is_refused() {
    let w = world();
    let mut m = message(&["oscar@example.org"], &[]);
    m.from = address("other@example.org");
    let err = w.protect(&m, SIGN).unwrap_err();
    assert!(
        matches!(err, SmimeProtectError::NoOwnCertificate),
        "{err:?}"
    );
    // alice's second SAN address is hers: it signs.
    m.from = address("alice.second@example.org");
    assert!(w.protect(&m, SIGN).unwrap().is_some());
}

#[test]
fn the_draft_server_copy_is_encrypted_to_the_sender_only_with_the_subject_inside() {
    let w = world();
    let raw = smime::encrypt_to_self(
        &w.store,
        w.account,
        &message(&["oscar@example.org"], &["heidi@example.org"]),
        NOW,
    )
    .unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains(CANARY));
    assert!(!headers(&raw).contains("Subject: Plans"));
    let e = enveloped(&raw);
    assert_eq!(e.recipients.len(), 1);
    assert_eq!(serial(&e.recipients[0]), serial_of("alice"));
    assert_eq!(
        e.recipients[0].key_encryption_algorithm.as_deref(),
        Some(RSA_ENCRYPTION)
    );
}

fn choose(
    w: &World,
    keys: &dyn SmimeKeyOps,
    to: &[&str],
    encrypt: bool,
    ac: Recommendation,
) -> SchemeChoice {
    smime::choose_scheme(&w.store, keys, w.account, ALICE, to, encrypt, ac, NOW).unwrap()
}

#[test]
fn choose_scheme_truth_table() {
    let w = world();
    let none = TestKeyOps::new();
    let ready = SchemeChoice {
        scheme: Some(Scheme::Smime),
        reason: ChoiceReason::SmimeReady,
    };
    let to_all = ["oscar@example.org", "heidi@example.org"];
    let to_some = ["oscar@example.org", "bob@example.org"];
    let to_none = ["bob@example.org"];
    // Own certificate, every recipient has one: S/MIME whatever Autocrypt says.
    for ac in [Recommendation::Disable, Recommendation::Encrypt] {
        assert_eq!(choose(&w, &w.keys, &to_all, true, ac), ready);
    }
    // Own certificate, a recipient missing.
    assert_eq!(
        choose(&w, &w.keys, &to_some, true, Recommendation::Available),
        SchemeChoice {
            scheme: Some(Scheme::OpenPgp),
            reason: ChoiceReason::RecipientsMissing {
                addresses: vec!["bob@example.org".into()]
            },
        }
    );
    assert_eq!(
        choose(&w, &w.keys, &to_some, true, Recommendation::Disable).scheme,
        None
    );
    // No own key, every recipient has a certificate.
    assert_eq!(
        choose(&w, &none, &to_all, true, Recommendation::Discourage),
        SchemeChoice {
            scheme: Some(Scheme::OpenPgp),
            reason: ChoiceReason::NoOwnCertificate,
        }
    );
    // Neither.
    assert_eq!(
        choose(&w, &none, &to_none, true, Recommendation::Disable),
        SchemeChoice {
            scheme: None,
            reason: ChoiceReason::NoCommonScheme,
        }
    );
    // EC recipients can't be encrypted to: carol counts as missing.
    assert_eq!(
        choose(
            &w,
            &w.keys,
            &["carol@example.org"],
            true,
            Recommendation::Disable
        )
        .reason,
        ChoiceReason::RecipientsMissing {
            addresses: vec!["carol@example.org".into()]
        }
    );
    // Sign only: the own certificate is enough, recipients don't matter.
    assert_eq!(
        choose(&w, &w.keys, &to_none, false, Recommendation::Disable),
        ready
    );
    assert_eq!(
        choose(&w, &none, &to_all, false, Recommendation::Disable),
        SchemeChoice {
            scheme: Some(Scheme::OpenPgp),
            reason: ChoiceReason::NoOwnCertificate,
        }
    );
}

fn draft(w: &World, to: &[&str], bcc: &[&str], security: ComposeSecurity) -> ComposeDraft {
    ComposeDraft {
        account_id: w.account,
        to: to.iter().map(|a| (*a).to_owned()).collect(),
        cc: vec![],
        bcc: bcc.iter().map(|a| (*a).to_owned()).collect(),
        subject: "Plans".into(),
        body_text: format!("Hello,\n{CANARY}\nFrom Alice\n"),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        security: Some(security),
        identity: None,
    }
}

const SMIME_BOTH: ComposeSecurity = ComposeSecurity {
    sign: true,
    encrypt: true,
    allow_unencrypted: false,
    scheme: Scheme::Smime,
};

#[test]
fn the_outbox_queues_an_smime_message_with_no_plaintext_at_rest() {
    let w = world();
    let kw = MemoryKeyWrap::new();
    let d = draft(
        &w,
        &["oscar@example.org"],
        &["heidi@example.org"],
        SMIME_BOTH,
    );
    let id = enqueue_protected_with(&w.store, &kw, &w.keys, &d, None, NOW, NOW).unwrap();
    let m = w.store.get_outbox(id).unwrap().unwrap();
    assert!(!String::from_utf8_lossy(&m.raw).contains(CANARY));
    assert!(headers(&m.raw).contains("application/pkcs7-mime"));
    assert!(!m.envelope_to.iter().any(|a| a == "heidi@example.org"));
}

#[test]
fn the_outbox_maps_smime_refusals_to_send_errors_and_never_falls_back() {
    let w = world();
    let kw = MemoryKeyWrap::new();
    let d = draft(&w, &["bob@example.org"], &[], SMIME_BOTH);
    assert_eq!(
        enqueue_protected_with(&w.store, &kw, &w.keys, &d, None, NOW, NOW).unwrap_err(),
        SendError::MissingKeys {
            addresses: vec!["bob@example.org".into()]
        }
    );
    // Confirmed unencrypted: signed only, with S/MIME, never OpenPGP.
    let mut allowed = d.clone();
    allowed.security.as_mut().expect("chosen").allow_unencrypted = true;
    let id = enqueue_protected_with(&w.store, &kw, &w.keys, &allowed, None, NOW, NOW).unwrap();
    let raw = w.store.get_outbox(id).unwrap().unwrap().raw;
    assert!(headers(&raw).contains("application/pkcs7-signature"));
    // Without the platform's key ops (the FFI until #668 part B): no key of her own.
    let to_oscar = draft(&w, &["oscar@example.org"], &[], SMIME_BOTH);
    assert_eq!(
        mailcrane_core::outbox::enqueue_protected(&w.store, &kw, &to_oscar, None, NOW, NOW)
            .unwrap_err(),
        SendError::NoOwnKey
    );
    assert_eq!(
        enqueue_protected_with(&w.store, &kw, &Locked(&w.keys), &to_oscar, None, NOW, NOW)
            .unwrap_err(),
        SendError::KeyUnavailable
    );
}

/// `choose_scheme` agrees with `protect` (#668 review): a From whose own certificate signs but
/// can't be encrypted to (carol's P-256) is S/MIME-ready when the account's own RSA certificate
/// takes the sender's copy, as `protect` does; and a message that is signed needs a signing
/// certificate even when the From has an encryptable one.
#[test]
fn choose_scheme_follows_protect_for_the_signer_and_the_senders_copy() {
    let w = world();
    smime::import_pkcs12(
        &w.store,
        &w.keys,
        w.account,
        &fixture("carol-p256.p12"),
        PASSWORD,
        NOW,
    )
    .unwrap();
    let carol = "carol@example.org";
    let to = ["oscar@example.org"];
    let chosen = smime::choose_scheme(
        &w.store,
        &w.keys,
        w.account,
        carol,
        &to,
        true,
        Recommendation::Disable,
        NOW,
    )
    .unwrap();
    assert_eq!(chosen.scheme, Some(Scheme::Smime));
    assert_eq!(chosen.reason, ChoiceReason::SmimeReady);
    let mut draft = message(&to, &[]);
    draft.from = address(carol);
    let sent = smime::protect(
        &w.store,
        &w.keys,
        w.account,
        &draft,
        Wanted {
            sign: true,
            encrypt: true,
        },
        NOW,
    )
    .unwrap()
    .unwrap();
    let e = enveloped(&sent.main);
    let serials: Vec<_> = e.recipients.iter().map(serial).collect();
    assert!(serials.contains(&serial_of("alice")));
    assert!(serials.contains(&serial_of("oscar-9999")));
}

// #2430: a signature carries the signer's intermediates. mia's and noel's `.p12`s (in
// `chain/`) hold their whole chains, root first; a peer that trusts only the root can then build
// the path. The fixtures' README draws the tree.

const MIA: &str = "mia@example.org";
const NOEL: &str = "noel@example.org";

fn chain_der(name: &str) -> Vec<u8> {
    fixture(&format!("chain/{name}.der"))
}

/// An account for `email` with its `chain/<name>.p12` imported (the key with its whole chain),
/// and the other chain leaf as a peer certificate.
fn chain_world(email: &str, name: &str, peer: &str) -> World {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let account = store
        .insert_account(&NewAccount {
            display_name: "Example".into(),
            email: email.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: email.into(),
        })
        .unwrap();
    let keys = TestKeyOps::new();
    smime::import_pkcs12(
        &store,
        &keys,
        account,
        &fixture(&format!("chain/{name}.p12")),
        PASSWORD,
        NOW,
    )
    .unwrap();
    smime::add_peer_certificate(&store, account, &chain_der(peer), None, NOW).unwrap();
    World {
        _dir: dir,
        store,
        keys,
        account,
    }
}

fn message_from(from: &str, to: &str) -> OutgoingMessage {
    OutgoingMessage {
        from: address(from),
        ..message(&[to], &[])
    }
}

/// The certificates the `smime.p7s` of a `multipart/signed` message carries, DER.
fn carried(raw: &[u8]) -> Vec<Vec<u8>> {
    let text = std::str::from_utf8(raw).unwrap();
    let h = headers(raw);
    let boundary = h
        .split("boundary=")
        .nth(1)
        .unwrap()
        .trim_start_matches('"')
        .split(['"', ';', '\r'])
        .next()
        .unwrap()
        .to_owned();
    let part = text
        .split(&format!("--{boundary}"))
        // The first piece is the message's own headers, whose protocol= names the type too.
        .skip(1)
        .find(|p| p.contains("application/pkcs7-signature"))
        .unwrap();
    let (_, body) = part.split_once("\r\n\r\n").unwrap();
    let b64: String = body.split("\r\n").collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .unwrap();
    match parse_content_info(&der).unwrap() {
        CmsContent::Signed(s) => s.certificates,
        other => panic!("not signed-data: {other:?}"),
    }
}

/// The fixtures a chain test may meet, by name: "chain/" ones under `chain/`.
const NAMED: &[&str] = &[
    "chain/mia",
    "chain/noel",
    "chain/inter-a",
    "chain/inter-b",
    "chain/inter-a-expired",
    "chain/root",
    "alice",
    "alice-renewed",
    "ca",
    "carol",
    "dave",
    "erin-weak",
    "grace-pss",
    "heidi-no-usage",
    "ivan-any-eku",
    "judy-server-auth",
    "oscar-9999",
];

/// `ders` by fixture name, sorted, so a failure reads as names rather than bytes.
fn names(ders: &[Vec<u8>]) -> Vec<String> {
    let mut out: Vec<String> = ders
        .iter()
        .map(|der| {
            NAMED
                .iter()
                .find(|n| fixture(&format!("{n}.der")) == *der)
                .map_or_else(
                    || "?".to_owned(),
                    |n| n.trim_start_matches("chain/").to_owned(),
                )
        })
        .collect();
    out.sort();
    out
}

fn want(list: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = list.iter().map(|n| (*n).to_owned()).collect();
    out.sort();
    out
}

/// Opens `raw` as the account's own copy would be, trusting only the chain's root.
fn chain_status(w: &World, raw: &[u8], from: &str) -> Option<ChainStatus> {
    let alias = w.keys.aliases().unwrap().pop().unwrap();
    let leaf = mailcrane_smime::parse_certificate(&chain_der("mia")).unwrap();
    let own = [OwnKey {
        certificate: &leaf,
        alias: &alias,
    }];
    let validator = TestChainValidator::new(vec![chain_der("root")]);
    let keys = SmimeKeys {
        own: &own,
        ops: &w.keys,
        validator: &validator,
        now: NOW,
    };
    open_protected(raw, from, &keys)
        .unwrap()
        .status
        .smime
        .unwrap()
        .chain
}

#[test]
fn a_signature_carries_the_intermediates_and_never_the_root() {
    let w = chain_world(MIA, "mia", "noel");
    let p = smime::protect(
        &w.store,
        &w.keys,
        w.account,
        &message_from(MIA, NOEL),
        SIGN,
        NOW,
    )
    .unwrap()
    .unwrap();
    assert_eq!(names(&carried(&p.main)), want(&["mia", "inter-a"]));
    // A peer that holds only the root builds the path from what the message carries.
    assert_eq!(chain_status(&w, &p.main, MIA), Some(ChainStatus::Trusted));

    let w = chain_world(NOEL, "noel", "mia");
    let p = smime::protect(
        &w.store,
        &w.keys,
        w.account,
        &message_from(NOEL, MIA),
        SIGN,
        NOW,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        names(&carried(&p.main)),
        want(&["noel", "inter-b", "inter-a"])
    );
}

#[test]
fn a_signed_and_encrypted_message_carries_them_inside_and_opens_trusted() {
    let w = chain_world(MIA, "mia", "noel");
    let p = smime::protect(
        &w.store,
        &w.keys,
        w.account,
        &message_from(MIA, NOEL),
        BOTH,
        NOW,
    )
    .unwrap()
    .unwrap();
    assert!(headers(&p.main).contains("enveloped-data"));
    assert_eq!(chain_status(&w, &p.main, MIA), Some(ChainStatus::Trusted));
}

/// alice's `.p12` holds her leaf and the self-signed CA: the root is never sent.
#[test]
fn a_chain_of_the_root_alone_sends_the_leaf_alone() {
    let w = world();
    let p = w
        .protect(&message(&["carol@example.org"], &[]), SIGN)
        .unwrap()
        .unwrap();
    assert_eq!(names(&carried(&p.main)), want(&["alice"]));
}

/// mia's key with whatever chain a test gives: `None` is a keystore that can't read it.
struct WithChain<'a> {
    keys: &'a TestKeyOps,
    chain: Option<Vec<Vec<u8>>>,
}

impl SmimeKeyOps for WithChain<'_> {
    fn sign(
        &self,
        alias: &str,
        algorithm: mailcrane_smime::SignatureAlgorithm,
        digest: &[u8],
    ) -> Result<Vec<u8>, smime::KeyOpsError> {
        self.keys.sign(alias, algorithm, digest)
    }

    fn decrypt_key_transport(
        &self,
        alias: &str,
        transport: KeyTransport,
        wrapped: &[u8],
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, smime::KeyOpsError> {
        self.keys.decrypt_key_transport(alias, transport, wrapped)
    }

    fn has_key(&self, alias: &str) -> bool {
        self.keys.has_key(alias)
    }

    fn certificate_chain(&self, _: &str) -> Result<Vec<Vec<u8>>, smime::KeyOpsError> {
        self.chain
            .clone()
            .ok_or(smime::KeyOpsError::Failed { reason: "keystore" })
    }
}

fn signed_with_chain(w: &World, chain: Option<Vec<Vec<u8>>>) -> Vec<String> {
    let ops = WithChain {
        keys: &w.keys,
        chain,
    };
    let p = smime::protect(
        &w.store,
        &ops,
        w.account,
        &message_from(MIA, NOEL),
        SIGN,
        NOW,
    )
    .unwrap()
    .unwrap();
    names(&carried(&p.main))
}

#[test]
fn a_chain_that_cannot_be_read_or_parsed_sends_the_leaf_alone() {
    let w = chain_world(MIA, "mia", "noel");
    let leaf = want(&["mia"]);
    assert_eq!(signed_with_chain(&w, None), leaf);
    assert_eq!(signed_with_chain(&w, Some(Vec::new())), leaf);
    assert_eq!(
        signed_with_chain(&w, Some(vec![b"not a certificate".to_vec(), Vec::new()])),
        leaf
    );
}

#[test]
fn the_stored_order_and_repeats_do_not_change_what_is_carried() {
    let w = chain_world(MIA, "mia", "noel");
    let expected = want(&["mia", "inter-a"]);
    for chain in [
        vec![chain_der("mia"), chain_der("inter-a"), chain_der("root")],
        vec![chain_der("root"), chain_der("inter-a"), chain_der("mia")],
        vec![
            chain_der("inter-a"),
            chain_der("mia"),
            chain_der("inter-a"),
            chain_der("mia"),
        ],
    ] {
        assert_eq!(signed_with_chain(&w, Some(chain)), expected);
    }
}

/// Lead decision on #2430: an expired intermediate is carried too; the peer's validation
/// decides what it means.
#[test]
fn an_expired_intermediate_is_carried() {
    let w = chain_world(MIA, "mia", "noel");
    assert_eq!(
        signed_with_chain(
            &w,
            Some(vec![chain_der("mia"), chain_der("inter-a-expired")])
        ),
        want(&["mia", "inter-a-expired"])
    );
}

/// Review of #2430: a `.p12` export may bundle certificates that aren't on the signer's path (an
/// old leaf, someone else's certificate). Only the path is carried, never those.
#[test]
fn only_the_path_is_carried_and_only_so_much_is_read() {
    let w = chain_world(MIA, "mia", "noel");
    let mut others: Vec<Vec<u8>> = [
        "alice",
        "alice-renewed",
        "carol",
        "dave",
        "erin-weak",
        "grace-pss",
        "heidi-no-usage",
        "ivan-any-eku",
        "judy-server-auth",
        "oscar-9999",
    ]
    .iter()
    .map(|n| fixture(&format!("{n}.der")))
    .collect();
    others.extend(["noel", "inter-b", "inter-a-expired", "inter-a"].map(chain_der));
    let mut chain = vec![chain_der("mia")];
    chain.extend(others.iter().cloned());
    chain.extend(others.iter().cloned());
    // inter-b (under inter-a, but not mia's issuer) and noel are off the path too; both copies
    // of inter-a, the current and the expired, are on it.
    assert_eq!(
        signed_with_chain(&w, Some(chain)),
        want(&["mia", "inter-a", "inter-a-expired"])
    );

    // Past the entries a send reads, nothing more is looked at: inter-a, after 40 that don't
    // parse, is left out.
    let mut chain = vec![b"junk".to_vec(); 40];
    chain.push(chain_der("inter-a"));
    assert_eq!(signed_with_chain(&w, Some(chain)), want(&["mia"]));
}

/// Review of #2430: the signature and the chain it carries count toward the size limits before
/// the key is asked to sign, so a message too large once signed never prompts for the key. (Today
/// the peak bound refuses such a message before the content limit would; this keeps the order if
/// either limit moves.)
#[test]
fn a_message_too_large_once_signed_is_refused_before_the_key_is_asked() {
    let w = world();
    // An attachment sized so the entity lands a few KiB under the limit: under it as it is,
    // over it once a signature is added.
    let target = mailcrane_smime::MAX_BUILD_CONTENT_BYTES - 6 * 1024;
    let with = |n: usize| OutgoingMessage {
        attachments: vec![mailcrane_mime::OutgoingAttachment {
            filename: "big.bin".into(),
            mime_type: "application/octet-stream".into(),
            bytes: vec![0x5A; n],
        }],
        ..message(&["oscar@example.org"], &[])
    };
    let entity = |m: &OutgoingMessage| mailcrane_mime::build_parts(m).unwrap().entity.len();
    let mut n = target / 4 * 3;
    for _ in 0..4 {
        let have = entity(&with(n));
        n = (n as i64 + (target as i64 - have as i64) * 57 / 78) as usize;
    }
    let m = with(n);
    let have = entity(&m);
    assert!(
        have <= mailcrane_smime::MAX_BUILD_CONTENT_BYTES
            && have > mailcrane_smime::MAX_BUILD_CONTENT_BYTES - 12 * 1024,
        "{have}"
    );
    // Under the content limit as it is: signing alone gets as far as the key.
    let err = smime::protect(&w.store, &Locked(&w.keys), w.account, &m, SIGN, NOW).unwrap_err();
    assert!(
        matches!(
            err,
            SmimeProtectError::KeyOps(smime::KeyOpsError::AuthenticationRequired)
        ),
        "{err:?}"
    );
    // Signed, then enveloped: over it, and refused before signing.
    let err = smime::protect(&w.store, &Locked(&w.keys), w.account, &m, BOTH, NOW).unwrap_err();
    assert!(matches!(err, SmimeProtectError::TooLarge { .. }), "{err:?}");
}
