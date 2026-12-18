//! Reading S/MIME mail through the FFI (#667): the keys and validator the app installs
//! ([`crate::smime_keys`]), here a fake platform over `mailcrane-smime`'s test keystore, and what
//! the reader builds from what opens. The fixtures are `tests/fixtures/smime/messages/`, made by
//! `openssl cms`; core's `tests/smime_open.rs` checks their status table row by row.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::messages::tests::{fixture, header, setup, with_header_and_body};
use crate::messages::{
    inline_source, inner_listed, protected_body, served_entity, MessageBody, Protected,
    ProtectedBody,
};
use crate::smime_keys::tests::{bridge, not_installed, FakePlatformSmimeKeys};
use crate::smime_keys::SmimeKeysError;
use mailcrane_store::{FolderId, SmimeCertSource};

const PASSWORD: &str = "fixture-password";
/// 15 Jan 2027: inside every fixture certificate's validity but bob-expired's.
const NOW: i64 = 1_800_000_000;
const BOB: &str = "bob@example.org";

fn message(name: &str) -> Vec<u8> {
    fixture("smime/messages", name)
}

/// Alice's account, her `.p12` imported into a fake platform that trusts the fixtures' CA.
struct Reader {
    _dir: tempfile::TempDir,
    path: String,
    folder: FolderId,
    store: Store,
    account: AccountId,
    keys: ForeignSmimeKeys,
    fake: Arc<FakePlatformSmimeKeys>,
    next_uid: std::cell::Cell<u32>,
}

fn reader() -> Reader {
    let (dir, path, folder) = setup();
    let store = Store::open(&path).unwrap();
    let account = store.list_accounts().unwrap()[0].id;
    let fake = FakePlatformSmimeKeys::new(vec![message("ca.der")]);
    let keys = bridge(&fake);
    smime::import_pkcs12(&store, &keys, account, &message("alice.p12"), PASSWORD, NOW).unwrap();
    Reader {
        _dir: dir,
        path,
        folder,
        store,
        account,
        keys,
        fake,
        next_uid: std::cell::Cell::new(1),
    }
}

impl Reader {
    /// Stores `raw` as a message from bob; returns its id.
    fn stored(&self, raw: &[u8]) -> MessageId {
        let uid = self.next_uid.get();
        self.next_uid.set(uid + 1);
        let mut row = header(self.folder, uid, 1_000);
        row.from_addr = Some(BOB.into());
        MessageId(with_header_and_body(&self.path, &row, raw))
    }

    fn open_with(&self, keys: &ForeignSmimeKeys, name: &str) -> (Vec<u8>, pgp::Opened) {
        let raw = message(&format!("{name}.eml"));
        let id = self.stored(&raw);
        let Some(Kind::Smime { clear_signed }) = protection_kind(&raw) else {
            panic!("{name}: not S/MIME");
        };
        let opened = open_smime(&self.store, keys, id, clear_signed, &raw, BOB, NOW)
            .unwrap_or_else(|| panic!("{name}: not opened"));
        (raw, opened)
    }

    fn open(&self, name: &str) -> (Vec<u8>, pgp::Opened) {
        self.open_with(&self.keys, name)
    }

    fn peers(&self) -> usize {
        smime::certificates(&self.store, self.account)
            .unwrap()
            .iter()
            .filter(|row| row.source == SmimeCertSource::Peer)
            .count()
    }
}

fn detail(status: &CryptoStatus) -> SmimeCryptoDetail {
    status.smime.expect("an S/MIME status")
}

fn shown_text(body: &MessageBody) -> &str {
    match body {
        MessageBody::Plain { text, .. } => text,
        other => panic!("not plain text: {other:?}"),
    }
}

#[test]
fn protection_kind_tells_smime_from_openpgp_and_plain_mail() {
    let kind = |dir: &str, name: &str| protection_kind(&fixture(dir, name));
    assert_eq!(
        kind("smime/messages", "signed-trusted.eml"),
        Some(Kind::Smime { clear_signed: true })
    );
    for name in [
        "enveloped-cbc.eml",
        "auth-enveloped-gcm.eml",
        "signed-opaque-stream.eml",
    ] {
        assert_eq!(
            kind("smime/messages", name),
            Some(Kind::Smime {
                clear_signed: false
            }),
            "{name}"
        );
    }
    assert_eq!(kind("pgp", "encrypted-html-view.eml"), Some(Kind::OpenPgp));
    assert_eq!(
        protection_kind(b"From: bob@example.org\r\nSubject: Hi\r\n\r\nHello\r\n"),
        None
    );
}

#[test]
fn gcm_with_a_signature_inside_shows_its_entity_under_a_full_status() {
    let alice = reader();
    let (_, opened) = alice.open("auth-enveloped-gcm-signed-inside");
    let status = CryptoStatus::from(opened.status.clone());
    assert_eq!(status.encryption, CryptoEncryption::Decrypted);
    assert!(matches!(
        status.signature,
        CryptoSignature::Valid {
            on_file_for_sender: true,
            ..
        }
    ));
    assert_eq!(status.coverage, CryptoCoverage::Whole);
    assert_eq!(
        detail(&status),
        SmimeCryptoDetail {
            integrity: Some(SmimeIntegrity::Authenticated),
            chain: Some(SmimeChainStatus::Trusted),
            revocation_checked: false,
        }
    );
    assert!(!status.text_only);
    let protected = Protected::of(Some(&opened));
    assert!(matches!(protected.body, ProtectedBody::Entity(_)));
    assert!(!protected.text_only);
    // A valid, trusted signature naming the sender: bob's certificate is kept.
    assert_eq!(alice.peers(), 1);
}

#[test]
fn cbc_without_a_signature_is_shown_as_text_only() {
    let alice = reader();
    let (raw, opened) = alice.open("enveloped-cbc");
    let status = CryptoStatus::from(opened.status.clone());
    assert_eq!(status.encryption, CryptoEncryption::Decrypted);
    assert!(status.text_only);
    assert_eq!(
        detail(&status).integrity,
        Some(SmimeIntegrity::Unauthenticated)
    );
    let protected = Protected::of(Some(&opened));
    assert!(protected.text_only);
    // The decrypted content is HTML: shown as its text, never as HTML.
    let body = protected_body(protected.body, protected.entity, true, true);
    let text = shown_text(&body);
    assert!(
        text.contains("Hello from the example.org S/MIME fixtures."),
        "{text}"
    );
    assert!(!text.contains('<'), "{text}");
    // No `cid:` image is served for it, from either copy.
    assert_eq!(inline_source(&raw, Some(&opened)), None);
    // Its parts are still served, for the list and `save_attachment` (core's text_only contract).
    assert!(served_entity(&opened).is_some());
}

/// #2469 review: decrypt asks whether the key is stored, never the "can sign now" probe, so a
/// probe that fails (a busy StrongBox, a key that wants the user) never stops a decrypt; an
/// invalidated key is still caught, by the unwrap itself.
#[test]
fn decrypt_never_runs_the_usable_probe() {
    let alice = reader();
    alice.fake.fail_usable_with(Some(SmimeKeysError::Failed {
        reason: "keystore".to_owned(),
    }));
    let (_, opened) = alice.open("enveloped-cbc");
    assert_eq!(opened.status.encryption, pgp::Encryption::Decrypted);
    assert!(
        !alice.fake.calls.lock().unwrap().contains(&"key_usable"),
        "decrypt ran the key_usable probe"
    );
    alice.fake.fail_usable_with(None);
    let own = smime::certificates(&alice.store, alice.account)
        .unwrap()
        .into_iter()
        .find(|row| row.source == SmimeCertSource::Own)
        .unwrap();
    alice
        .fake
        .invalidate(&smime::key_alias(alice.account, &own.fingerprint));
    let (_, opened) = alice.open("enveloped-cbc");
    assert_eq!(
        opened.status.encryption,
        pgp::Encryption::CannotDecrypt(pgp::CannotDecrypt::KeysUnavailable)
    );
    assert!(opened.content.is_none());
}

#[test]
fn authenticated_content_serves_its_parts() {
    let alice = reader();
    let (_, opened) = alice.open("auth-enveloped-gcm");
    assert!(!opened.status.text_only());
    let served = served_entity(&opened).expect("the decrypted entity");
    assert_eq!(served.kind, pgp::ContentKind::Entity);
}

#[test]
fn text_only_content_never_becomes_html_a_link_or_an_image() {
    let html = b"Content-Type: text/html; charset=utf-8\r\n\r\n<p>Hi <a href=\"https://attacker.example.net/leak\">read more</a> <img src=\"cid:x@example.org\"></p>\r\n";
    let opened = pgp::Opened {
        content: Some(pgp::Content {
            bytes: zeroize::Zeroizing::new(html.to_vec()),
            kind: pgp::ContentKind::Entity,
        }),
        status: pgp::CryptoStatus {
            encryption: pgp::Encryption::Decrypted,
            signature: pgp::Signature::None,
            coverage: pgp::Coverage::Partial,
            scheme: pgp::Scheme::Smime,
            smime: Some(pgp::SmimeDetail {
                integrity: Some(pgp::Integrity::Unauthenticated),
                chain: None,
                revocation_checked: false,
            }),
        },
    };
    let protected = Protected::of(Some(&opened));
    // Remote content asked for: still text.
    let body = protected_body(protected.body, protected.entity, protected.text_only, true);
    let text = shown_text(&body);
    assert!(text.contains("read more"), "{text}");
    assert!(!text.contains("attacker"), "{text}");
    assert!(!text.contains("cid:"), "{text}");
    assert_eq!(inline_source(b"outer", Some(&opened)), None);
}

/// Opened content with an inline `cid:` image and an HTML file, under `integrity`.
fn opened_with_parts(integrity: pgp::Integrity) -> pgp::Opened {
    let entity = b"Content-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Hi <img src=\"cid:pic@example.org\"></p>\r\n\
--b\r\nContent-Type: image/png\r\nContent-ID: <pic@example.org>\r\nContent-Disposition: inline; filename=pic.png\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n\
--b\r\nContent-Type: text/html; name=x.html\r\nContent-Disposition: attachment; filename=x.html\r\n\r\n<img src=\"https://attacker.example.net/?\">\r\n\
--b--\r\n";
    let text_only = integrity == pgp::Integrity::Unauthenticated;
    pgp::Opened {
        content: Some(pgp::Content {
            bytes: zeroize::Zeroizing::new(entity.to_vec()),
            kind: pgp::ContentKind::Entity,
        }),
        status: pgp::CryptoStatus {
            encryption: pgp::Encryption::Decrypted,
            signature: pgp::Signature::None,
            coverage: if text_only {
                pgp::Coverage::Partial
            } else {
                pgp::Coverage::Whole
            },
            scheme: pgp::Scheme::Smime,
            smime: Some(pgp::SmimeDetail {
                integrity: Some(integrity),
                chain: None,
                revocation_checked: false,
            }),
        },
    }
}

#[test]
fn text_only_parts_are_listed_as_plain_files_with_no_preview() {
    let opened = opened_with_parts(pgp::Integrity::Unauthenticated);
    let protected = Protected::of(Some(&opened));
    assert!(protected.text_only);
    let entity = protected.entity.as_ref().expect("the parsed entity");
    let listed = inner_listed(entity, protected.text_only);
    let names: Vec<&str> = listed.iter().map(|l| l.info.name.as_str()).collect();
    assert_eq!(names, ["pic.png", "x.html"]);
    for l in &listed {
        // Name, type and size only: nothing inline, no Content-ID for the body to show.
        assert!(!l.inline, "{}", l.info.name);
        assert_eq!(l.content_id, None, "{}", l.info.name);
        assert!(l
            .info
            .part_id
            .starts_with(crate::messages::PROTECTED_PART_PREFIX));
        assert!(!l.info.mime_type.is_empty());
    }
    assert_eq!(listed[1].info.mime_type, "text/html");
    // Saved from the opened copy when asked; no inline image served from it.
    assert!(served_entity(&opened).is_some());
    assert_eq!(inline_source(b"outer", Some(&opened)), None);
    // The body stays text: the image is not shown.
    let body = protected_body(protected.body, protected.entity, true, true);
    assert!(!shown_text(&body).contains("cid:"));
}

#[test]
fn authenticated_parts_keep_their_inline_image() {
    let opened = opened_with_parts(pgp::Integrity::Authenticated);
    let protected = Protected::of(Some(&opened));
    assert!(!protected.text_only);
    let listed = inner_listed(protected.entity.as_ref().unwrap(), false);
    let pic = listed.iter().find(|l| l.info.name == "pic.png").unwrap();
    assert!(pic.inline);
    assert_eq!(pic.content_id.as_deref(), Some("pic@example.org"));
    assert!(inline_source(b"outer", Some(&opened)).is_some());
}

#[test]
fn a_clear_signed_message_is_shown_as_received() {
    let alice = reader();
    let (raw, opened) = alice.open("signed-trusted");
    assert!(opened.content.is_none());
    assert!(shown_content(&opened).is_none());
    let status = CryptoStatus::from(opened.status.clone());
    assert_eq!(status.encryption, CryptoEncryption::None);
    assert!(matches!(
        status.signature,
        CryptoSignature::Valid {
            on_file_for_sender: true,
            ..
        }
    ));
    assert_eq!(detail(&status).chain, Some(SmimeChainStatus::Trusted));
    assert!(matches!(
        Protected::of(Some(&opened)).body,
        ProtectedBody::Unprotected
    ));
    assert_eq!(inline_source(&raw, Some(&opened)), Some(raw.as_slice()));
    assert_eq!(alice.peers(), 1);
}

#[test]
fn an_opaque_signed_message_shows_its_signed_content() {
    let alice = reader();
    let (raw, opened) = alice.open("signed-opaque-stream");
    let status = CryptoStatus::from(opened.status.clone());
    assert_eq!(status.encryption, CryptoEncryption::None);
    assert!(matches!(status.signature, CryptoSignature::Valid { .. }));
    let content = shown_content(&opened).expect("the signed content");
    assert_eq!(content.kind, pgp::ContentKind::Entity);
    let protected = Protected::of(Some(&opened));
    let ProtectedBody::Entity(bytes) = protected.body else {
        panic!("not the signed entity");
    };
    assert_eq!(bytes, content.bytes.as_slice());
    assert_eq!(
        inline_source(&raw, Some(&opened)),
        Some(content.bytes.as_slice())
    );
    // Its `smime.p7m` is the message's own S/MIME, not a file (RFC 8551 §3.2.1, #2443): the
    // reader leaves it out, and the paperclip, which counts what the reader lists (#1405), is
    // off.
    let id = alice.stored(&raw);
    let listed = crate::messages::get_message_with(&alice.path, id.0, false, None)
        .unwrap()
        .attachments;
    assert!(listed.is_empty(), "{listed:?}");
    let paperclip = Store::open(&alice.path)
        .unwrap()
        .get_message_header(id)
        .unwrap()
        .unwrap()
        .details
        .has_attachments;
    assert!(!paperclip);
}

#[test]
fn before_the_keys_are_installed_nothing_reads_as_lost_or_trusted() {
    let alice = reader();
    let none = not_installed();
    let (_, opened) = alice.open_with(&none, "enveloped-cbc");
    assert_eq!(
        opened.status.encryption,
        pgp::Encryption::CannotDecrypt(pgp::CannotDecrypt::Unsupported)
    );
    assert!(opened.content.is_none());
    let (_, opened) = alice.open_with(&none, "signed-trusted");
    let status = CryptoStatus::from(opened.status);
    assert!(matches!(
        status.signature,
        CryptoSignature::Valid {
            on_file_for_sender: false,
            ..
        }
    ));
    assert_eq!(detail(&status).chain, Some(SmimeChainStatus::Failed));
    assert_eq!(alice.peers(), 0);
}

#[test]
fn a_message_with_no_account_is_not_opened() {
    let alice = reader();
    let raw = message("enveloped-cbc.eml");
    assert!(open_smime(
        &alice.store,
        &alice.keys,
        MessageId(9_999),
        false,
        &raw,
        BOB,
        NOW
    )
    .is_none());
}

/// Standard base64 with padding, for the hostile cases.
fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// An `application/pkcs7-mime` message whose base64 body is `body`.
fn pkcs7_message(body: &str, smime_type: &str) -> Vec<u8> {
    format!(
        "From: {BOB}\r\nTo: alice@example.org\r\nSubject: x\r\nMIME-Version: 1.0\r\n\
         Content-Type: application/pkcs7-mime; smime-type={smime_type}; name=smime.p7m\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n{body}\r\n"
    )
    .into_bytes()
}

#[test]
fn hostile_cms_never_panics_and_never_shows_content() {
    let alice = reader();
    // A length that claims 2 GiB.
    let huge = [0x30, 0x84, 0x7f, 0xff, 0xff, 0xff, 0x06, 0x09];
    // Nesting far past any depth limit.
    let deep: Vec<u8> = std::iter::repeat_n([0x30u8, 0x80], 200).flatten().collect();
    // A real enveloped-data cut short: half its base64, whole quads only.
    let real = String::from_utf8(message("enveloped-cbc.eml")).unwrap();
    let real: String = real
        .replace("\r\n", "\n")
        .split_once("\n\n")
        .map(|(_, body)| body.chars().filter(|c| !c.is_whitespace()).collect())
        .unwrap();
    let cut = &real[..real.len() / 8 * 4];
    let cases: Vec<String> = vec![
        String::new(),
        base64(b"not der at all"),
        "!!!! not base64 ####".into(),
        base64(&huge),
        base64(&deep),
        cut.to_owned(),
    ];
    for (i, der) in cases.iter().enumerate() {
        for smime_type in ["enveloped-data", "authEnveloped-data", "signed-data"] {
            let raw = pkcs7_message(der, smime_type);
            let id = alice.stored(&raw);
            let Some(Kind::Smime { clear_signed }) = protection_kind(&raw) else {
                continue;
            };
            if let Some(opened) =
                open_smime(&alice.store, &alice.keys, id, clear_signed, &raw, BOB, NOW)
            {
                assert!(
                    opened.content.is_none(),
                    "case {i} ({smime_type}): content shown"
                );
                assert_ne!(
                    opened.status.encryption,
                    pgp::Encryption::Decrypted,
                    "case {i} ({smime_type})"
                );
            }
        }
    }
    assert_eq!(alice.peers(), 0);
}

#[test]
fn the_reader_reports_an_smime_status_and_hides_the_signature_part() {
    // Through `get_message`, with the app's keys not installed (tests never install them): the
    // signature still checks, the chain can't be.
    let alice = reader();
    let id = alice.stored(&message("signed-trusted.eml"));
    let detail_ = crate::messages::get_message_with(&alice.path, id.0, false, None).unwrap();
    let status = detail_.crypto.expect("a status");
    assert!(status.smime.is_some());
    assert!(!status.text_only);
    assert!(matches!(status.signature, CryptoSignature::Valid { .. }));
    assert!(
        detail_.attachments.iter().all(|a| a.name != "smime.p7s"),
        "{:?}",
        detail_.attachments
    );
    assert!(!matches!(detail_.body, MessageBody::NotDownloaded));
}

#[test]
fn openpgp_statuses_carry_no_smime_detail() {
    let status = CryptoStatus::from(pgp::CryptoStatus::openpgp(
        pgp::Encryption::Decrypted,
        pgp::Signature::None,
        pgp::Coverage::Whole,
    ));
    assert_eq!(status.smime, None);
    assert!(!status.text_only);
}
