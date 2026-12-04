//! Autocrypt header tests (#528). Every address is on example.org.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::{can_encrypt_to, generate, parse_keys, public_key_info_at};

/// Fixed "now" for the GnuPG fixtures: well after they were made, before any expiry.
const NOW: i64 = 1_790_000_000;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn public(name: &str) -> Vec<u8> {
    let mut keys = parse_keys(&fixture(name)).unwrap();
    keys.remove(0).public_key_bytes().unwrap()
}

#[test]
fn a_level_1_header_parses() {
    let value = format!(
        "addr=Alice@Example.org; prefer-encrypt=mutual; keydata={}",
        base64_encode(b"key bytes")
    );
    let header = parse_header(HeaderKind::Autocrypt, &value).unwrap();
    assert_eq!(header.addr, "alice@example.org", "lower-cased");
    assert_eq!(header.prefer_encrypt, PreferEncrypt::Mutual);
    assert_eq!(header.keydata, b"key bytes");
}

/// ASCII case only, as the core folds From, To and Cc: a Unicode upper-case letter stays, so
/// `JÖRG@example.org` in a header matches the From address the core sees (#528 review).
#[test]
fn addr_folds_ascii_case_only() {
    let value = format!(
        "addr=J\u{d6}RG@Example.org; keydata={}",
        base64_encode(b"k")
    );
    let header = parse_header(HeaderKind::Autocrypt, &value).unwrap();
    assert_eq!(header.addr, "j\u{d6}rg@example.org");
}

#[test]
fn folded_keydata_and_a_trailing_semicolon_parse() {
    let value = "addr=a@example.org;\r\n keydata=a2V5\r\n IGJ5\r\n dGVz;";
    let header = parse_header(HeaderKind::Autocrypt, value).unwrap();
    assert_eq!(header.keydata, b"key bytes");
    assert_eq!(header.prefer_encrypt, PreferEncrypt::NoPreference);
}

#[test]
fn underscore_attributes_are_ignored_and_others_make_it_invalid() {
    // Level 1 "The Autocrypt Header": non-critical attributes start with `_`.
    let ok = parse_header(
        HeaderKind::Autocrypt,
        "addr=a@example.org; _future=1; keydata=AAAA",
    );
    assert!(ok.is_ok());
    let bad = parse_header(
        HeaderKind::Autocrypt,
        "addr=a@example.org; future=1; keydata=AAAA",
    );
    assert_eq!(bad, Err(AutocryptError::UnknownAttribute));
}

#[test]
fn required_attributes_and_duplicates() {
    for (value, want) in [
        ("keydata=AAAA", AutocryptError::Missing),
        ("addr=a@example.org", AutocryptError::Missing),
        (
            "addr=a@example.org; addr=b@example.org; keydata=AAAA",
            AutocryptError::Duplicate,
        ),
        ("addr=a@example.org; keydata", AutocryptError::Syntax),
        ("addr=nobody; keydata=AAAA", AutocryptError::BadAddress),
        (
            "addr=a@b@example.org; keydata=AAAA",
            AutocryptError::BadAddress,
        ),
        (
            "addr=<a@example.org>; keydata=AAAA",
            AutocryptError::BadAddress,
        ),
        (
            "addr=a@example.org; keydata=AA*A",
            AutocryptError::BadBase64,
        ),
    ] {
        assert_eq!(
            parse_header(HeaderKind::Autocrypt, value),
            Err(want),
            "{value}"
        );
    }
}

#[test]
fn other_prefer_encrypt_values_and_gossip_are_no_preference() {
    let other = parse_header(
        HeaderKind::Autocrypt,
        "addr=a@example.org; prefer-encrypt=nopreference; keydata=AAAA",
    )
    .unwrap();
    assert_eq!(other.prefer_encrypt, PreferEncrypt::NoPreference);
    let gossip = parse_header(
        HeaderKind::Gossip,
        "addr=a@example.org; prefer-encrypt=mutual; keydata=AAAA",
    )
    .unwrap();
    assert_eq!(gossip.prefer_encrypt, PreferEncrypt::NoPreference);
}

#[test]
fn keydata_over_64_kib_is_refused_before_decoding() {
    let big = "A".repeat(MAX_KEYDATA_BYTES.div_ceil(3) * 4 + 4);
    let value = format!("addr=a@example.org; keydata={big}");
    assert_eq!(
        parse_header(HeaderKind::Autocrypt, &value),
        Err(AutocryptError::TooLarge)
    );
    // Exactly the limit decodes.
    let at_limit = base64_encode(&vec![7u8; MAX_KEYDATA_BYTES]);
    assert_eq!(base64_decode(&at_limit).unwrap().len(), MAX_KEYDATA_BYTES);
}

#[test]
fn base64_matches_rfc_4648_test_vectors() {
    // RFC 4648 §10.
    for (plain, encoded) in [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foob", "Zm9vYg=="),
        ("fooba", "Zm9vYmE="),
        ("foobar", "Zm9vYmFy"),
    ] {
        assert_eq!(base64_encode(plain.as_bytes()), encoded);
        assert_eq!(base64_decode(encoded).unwrap(), plain.as_bytes());
        // Padding may be left off.
        assert_eq!(
            base64_decode(encoded.trim_end_matches('=')).unwrap(),
            plain.as_bytes()
        );
    }
    for bad in ["Z", "Zg=a", "Zg===", "Zm9vY", "Z=g="] {
        assert!(base64_decode(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_formatted_header_folds_at_78_and_parses_back() {
    let key = public("alice.pub.asc");
    let field = format_header(
        HeaderKind::Autocrypt,
        "alice@example.org",
        PreferEncrypt::Mutual,
        &key,
    )
    .unwrap();
    assert!(field.starts_with("Autocrypt: addr=alice@example.org; prefer-encrypt=mutual; keydata="));
    assert!(field.ends_with("\r\n"));
    for line in field.trim_end_matches("\r\n").split("\r\n").skip(1) {
        assert!(
            line.starts_with(' '),
            "continuation lines start with a space"
        );
        assert!(line.len() <= 78);
    }
    let value = field.split_once(':').unwrap().1;
    let header = parse_header(HeaderKind::Autocrypt, value).unwrap();
    assert_eq!(header.keydata, key);
    assert_eq!(header.prefer_encrypt, PreferEncrypt::Mutual);
}

#[test]
fn gossip_never_writes_prefer_encrypt() {
    let field = format_header(
        HeaderKind::Gossip,
        "bob@example.org",
        PreferEncrypt::Mutual,
        b"k",
    )
    .unwrap();
    assert!(field.starts_with("Autocrypt-Gossip: addr=bob@example.org; keydata="));
    assert!(!field.contains("prefer-encrypt"));
}

#[test]
fn a_non_ascii_address_is_not_written() {
    assert_eq!(
        format_header(
            HeaderKind::Autocrypt,
            "zoë@example.org",
            PreferEncrypt::NoPreference,
            b"k"
        ),
        Err(AutocryptError::BadAddress)
    );
}

#[test]
fn the_minimal_key_keeps_one_user_id_and_the_encryption_subkey() {
    let full = public("alice.pub.asc");
    let minimal = minimal_key(&full, "alice@example.org", NOW).unwrap();
    assert!(minimal.len() <= full.len());
    let info = public_key_info_at(&minimal, NOW).unwrap();
    let full_info = public_key_info_at(&full, NOW).unwrap();
    assert_eq!(info.fingerprint, full_info.fingerprint);
    assert_eq!(info.user_ids.len(), 1);
    assert!(can_encrypt_to(&minimal, NOW));
    let parsed = SignedPublicKey::from_bytes(Cursor::new(&minimal)).unwrap();
    assert!(parsed.public_subkeys.len() <= 1);
    for user in &parsed.details.users {
        assert_eq!(
            user.signatures.len(),
            1,
            "only the newest self-certification"
        );
    }
}

#[test]
fn a_new_key_minimises_and_round_trips_through_a_header() {
    let secret = generate("Test <test@example.org>").unwrap();
    let full = secret.public_key_bytes().unwrap();
    let minimal = minimal_key(&full, "test@example.org", secret.info().created_at + 60).unwrap();
    let field = format_header(
        HeaderKind::Autocrypt,
        "test@example.org",
        PreferEncrypt::NoPreference,
        &minimal,
    )
    .unwrap();
    let header = parse_header(HeaderKind::Autocrypt, field.split_once(':').unwrap().1).unwrap();
    assert_eq!(header.keydata, minimal);
}

#[test]
fn keys_that_cant_be_encrypted_to_are_not_minimised() {
    for name in [
        "carol-sign-only.pub.asc",
        "dave-expired.pub.asc",
        "erin-revoked.pub.asc",
    ] {
        assert!(
            minimal_key(&public(name), "x@example.org", NOW).is_err(),
            "{name}"
        );
    }
    assert_eq!(
        minimal_key(b"not a key", "x@example.org", NOW),
        Err(KeyError::Malformed)
    );
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(256))]

    /// Any bytes encode and decode back, whatever whitespace folds them.
    #[test]
    fn base64_round_trips(
        bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..512),
        fold in 1usize..80,
    ) {
        let encoded = base64_encode(&bytes);
        let folded: String = encoded
            .as_bytes()
            .chunks(fold)
            .map(|c| String::from_utf8_lossy(c).into_owned())
            .collect::<Vec<_>>()
            .join("\r\n ");
        proptest::prop_assert_eq!(base64_decode(&folded).unwrap(), bytes);
    }

    /// Arbitrary values never panic.
    #[test]
    fn arbitrary_values_never_panic(value in ".{0,300}") {
        let _ = parse_header(HeaderKind::Autocrypt, &value);
        let _ = parse_header(HeaderKind::Gossip, &value);
    }
}
