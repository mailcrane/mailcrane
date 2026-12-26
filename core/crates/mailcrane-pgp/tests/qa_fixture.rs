//! The throwaway key and the encrypted message QA puts on the emulator and in
//! dev-mail (`scripts/fleet/qa/pgp-fixture.ps1`, #2975), so it can check what
//! needs a PGP key, such as the Unlock on the crypto banner (#2777).
//!
//! The files are in `tests/fixtures/qa/` and are made once by
//! `cargo test -p mailcrane-pgp --test qa_fixture -- --ignored write_qa_fixtures`
//! (a new run makes new keys, so run it only to change them). The tests below
//! keep them honest: the key opens with its passphrase, the message is for it
//! alone, and what it decrypts to still carries the attachment. Every identity
//! is on example.org.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use mailcrane_pgp::{
    decrypt, encrypt, export_secret_locked, generate, parse_keys, public_armored, public_key_info,
    recipient_key_ids, unlock, SecretKeyMaterial, SecretState,
};

/// The passphrase of the secret key file: a test value, public on purpose.
const PASSPHRASE: &[u8] = b"qa-pgp-test-passphrase";
/// The account dev-mail already has; the message is addressed to it.
const USER_ID: &str = "QA PGP Test <test@example.org>";
const ATTACHMENT_NAME: &str = "qa-attachment.txt";
const ATTACHMENT_TEXT: &str = "QA-PGP-ATTACHMENT: this file was inside the encrypted message.\r\n";
const BODY_TEXT: &str = "QA-PGP-BODY: if you can read this, the key unlocked and decrypted it.";

fn dir() -> String {
    format!("{}/tests/fixtures/qa", env!("CARGO_MANIFEST_DIR"))
}

fn read(name: &str) -> Vec<u8> {
    let path = format!("{}/{name}", dir());
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

fn base64_lines(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for (n, chunk) in bytes.chunks(3).enumerate() {
        if n > 0 && n % 19 == 0 {
            out.push_str("\r\n");
        }
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let v = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((v >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out.push_str("\r\n");
    out
}

/// The entity that gets encrypted (RFC 3156 §4): a text part and an attachment.
fn inner_entity() -> String {
    format!(
        "Content-Type: multipart/mixed; boundary=\"qa-inner\"\r\n\r\n\
--qa-inner\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
Content-Transfer-Encoding: 7bit\r\n\r\n\
{BODY_TEXT}\r\n\
--qa-inner\r\n\
Content-Type: text/plain; name=\"{ATTACHMENT_NAME}\"\r\n\
Content-Disposition: attachment; filename=\"{ATTACHMENT_NAME}\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\n\
{}\
--qa-inner--\r\n",
        base64_lines(ATTACHMENT_TEXT.as_bytes())
    )
}

fn outer_message(armored: &str) -> String {
    format!(
        "From: QA Sender <qa-sender@example.org>\r\n\
To: QA PGP Test <test@example.org>\r\n\
Date: Fri, 25 Dec 2026 09:00:00 +0000\r\n\
MIME-Version: 1.0\r\n\
Subject: QA encrypted message with an attachment\r\n\
Message-ID: <qa-pgp-fixture@example.org>\r\n\
Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\";\r\n \
boundary=\"qa-enc\"\r\n\r\n\
This is an OpenPGP/MIME encrypted message (RFC 3156).\r\n\
--qa-enc\r\n\
Content-Type: application/pgp-encrypted\r\n\
Content-Description: PGP/MIME version identification\r\n\r\n\
Version: 1\r\n\r\n\
--qa-enc\r\n\
Content-Type: application/octet-stream; name=\"encrypted.asc\"\r\n\
Content-Disposition: inline; filename=\"encrypted.asc\"\r\n\r\n\
{}\r\n\
--qa-enc--\r\n",
        crlf(armored.trim_end())
    )
}

#[test]
#[ignore = "writes fixtures"]
fn write_qa_fixtures() {
    let key = generate(USER_ID).unwrap();
    let public = key.public_key_bytes().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let armored = encrypt(inner_entity().as_bytes(), &[&public], None, now).unwrap();
    let locked = export_secret_locked(&key, PASSPHRASE).unwrap();
    std::fs::create_dir_all(dir()).unwrap();
    std::fs::write(format!("{}/qa-pgp.sec.asc", dir()), &*locked).unwrap();
    std::fs::write(
        format!("{}/qa-pgp.pub.asc", dir()),
        public_armored(&public).unwrap(),
    )
    .unwrap();
    std::fs::write(
        format!("{}/qa-pgp-encrypted.eml", dir()),
        outer_message(&armored),
    )
    .unwrap();
}

fn secret() -> SecretKeyMaterial {
    let mut keys = parse_keys(&read("qa-pgp.sec.asc")).unwrap();
    assert_eq!(keys.len(), 1);
    let key = keys.remove(0);
    assert_eq!(key.secret_state(), SecretState::Locked);
    unlock(key, Some(PASSPHRASE)).unwrap()
}

/// The armored message inside the .eml, as a mail app finds it.
fn armored_in_eml(eml: &str) -> &str {
    let from = eml.find("-----BEGIN PGP MESSAGE-----").unwrap();
    let end = "-----END PGP MESSAGE-----";
    let to = eml.find(end).unwrap() + end.len();
    &eml[from..to]
}

#[test]
fn the_secret_key_is_locked_and_opens_with_the_documented_passphrase() {
    secret();
    let mut keys = parse_keys(&read("qa-pgp.sec.asc")).unwrap();
    assert_eq!(keys[0].all_user_ids(), vec![USER_ID.as_bytes().to_vec()]);
    assert!(unlock(keys.remove(0), Some(b"not the passphrase")).is_err());
}

#[test]
fn the_public_key_file_is_the_same_key() {
    let public = parse_keys(&read("qa-pgp.pub.asc")).unwrap();
    assert_eq!(public.len(), 1);
    assert_eq!(public[0].info().fingerprint, secret().info().fingerprint,);
}

#[test]
fn the_message_is_for_that_key_alone_and_decrypts_with_its_attachment() {
    let eml = String::from_utf8(read("qa-pgp-encrypted.eml")).unwrap();
    assert!(eml.contains("multipart/encrypted"));
    assert!(eml.contains("\r\nTo: QA PGP Test <test@example.org>\r\n"));
    assert!(
        !eml.contains(ATTACHMENT_NAME),
        "the attachment must be inside the ciphertext"
    );
    assert!(
        !eml.contains("QA-PGP-BODY"),
        "the body must be inside the ciphertext"
    );
    let armored = armored_in_eml(&eml).replace("\r\n", "\n");
    assert_eq!(recipient_key_ids(armored.as_bytes()).unwrap().len(), 1);

    let key = secret();
    let out = decrypt(armored.as_bytes(), &[&key], &[]).unwrap();
    assert_eq!(out.decrypted_with(), key.info().fingerprint);
    let plain = String::from_utf8(out.plaintext().to_vec()).unwrap();
    assert!(plain.contains(BODY_TEXT));
    assert!(plain.contains(&format!("filename=\"{ATTACHMENT_NAME}\"")));
    assert!(plain.contains(&base64_lines(ATTACHMENT_TEXT.as_bytes())));
    let public = public_key_info(&key.public_key_bytes().unwrap()).unwrap();
    assert_eq!(public.fingerprint, key.info().fingerprint);
}

#[test]
fn another_key_cannot_read_the_message() {
    let eml = String::from_utf8(read("qa-pgp-encrypted.eml")).unwrap();
    let armored = armored_in_eml(&eml).replace("\r\n", "\n");
    let other = generate("Other <other@example.org>").unwrap();
    assert!(decrypt(armored.as_bytes(), &[&other], &[]).is_err());
}
