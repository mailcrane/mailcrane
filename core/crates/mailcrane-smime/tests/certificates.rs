//! Certificates against the OpenSSL oracle (`*.expected`, from `make-fixtures.sh`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{fixture, fixture_text, fixtures_with};
use mailcrane_smime::{parse_certificate, CertError, PublicKeyAlgorithm, UnsupportedKeyType};

/// The value after `key=` on the oracle line that starts with it.
fn oracle(expected: &str, key: &str) -> String {
    expected
        .lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or_else(|| panic!("no {key} in oracle"))
        .to_owned()
}

/// `YYYY-MM-DD HH:MM:SSZ` to unix seconds (days from civil, H. Hinnant).
fn unix(iso: &str) -> i64 {
    let n = |r: std::ops::Range<usize>| iso[r].parse::<i64>().unwrap();
    let (y, m, d) = (n(0..4), n(5..7), n(8..10));
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + n(11..13) * 3600 + n(14..16) * 60 + n(17..19)
}

#[test]
fn every_certificate_matches_openssl() {
    for name in fixtures_with(".expected") {
        if name.contains(".p12.") || name.contains(".asn1.") {
            continue;
        }
        let stem = name.trim_end_matches(".expected");
        let expected = fixture_text(&name);
        let cert = parse_certificate(&fixture(&format!("{stem}.der")))
            .unwrap_or_else(|e| panic!("{stem}: {e}"));
        // x509-cert writes RFC 4514's EMAIL where OpenSSL writes emailAddress; the rest of
        // the RFC 2253 form matches.
        let name = |field: &str| oracle(&expected, field).replace("emailAddress=", "EMAIL=");
        assert_eq!(cert.subject, name("subject"), "{stem} subject");
        assert_eq!(cert.issuer, name("issuer"), "{stem} issuer");
        let serial = oracle(&expected, "serial");
        assert_eq!(mailcrane_hex(&cert.serial), serial, "{stem} serial");
        assert_eq!(
            cert.not_before,
            unix(&oracle(&expected, "notBefore")),
            "{stem}"
        );
        assert_eq!(
            cert.not_after,
            unix(&oracle(&expected, "notAfter")),
            "{stem}"
        );
        assert_eq!(
            cert.fingerprint,
            oracle(&expected, "sha256 Fingerprint").replace(':', ""),
            "{stem} fingerprint"
        );
        // Every SAN address OpenSSL lists comes back, its domain lower-cased (RFC 5280 §7.5).
        if let Some(i) = expected
            .lines()
            .position(|l| l.starts_with("X509v3 Subject Alternative Name"))
        {
            let line = expected.lines().nth(i + 1).unwrap();
            for entry in line.split(',') {
                let entry = entry.trim().strip_prefix("email:").unwrap();
                let (local, domain) = entry.rsplit_once('@').unwrap();
                let address = format!("{local}@{}", domain.to_ascii_lowercase());
                assert!(
                    cert.addresses.contains(&address),
                    "{stem}: {address} missing"
                );
            }
        }
        let has_ku = expected.contains("X509v3 Key Usage");
        assert_eq!(cert.key_usage.is_some(), has_ku, "{stem} keyUsage");
        let has_eku = expected.contains("X509v3 Extended Key Usage");
        assert_eq!(cert.extended_key_usage.is_some(), has_eku, "{stem} EKU");
    }
}

fn mailcrane_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

#[test]
fn alice_is_an_rsa_identity_that_signs_and_encrypts() {
    let cert = parse_certificate(&fixture("alice.der")).unwrap();
    assert_eq!(cert.key.algorithm, PublicKeyAlgorithm::Rsa);
    assert_eq!(cert.key.bits, 2048);
    assert!(!cert.key.weak);
    assert_eq!(
        cert.addresses,
        ["alice@example.org", "Alice.Second@example.org"]
    );
    assert!(cert.can_sign && cert.can_encrypt);
    assert!(cert.subject_key_id.is_some());
    let ku = cert.key_usage.unwrap();
    assert!(ku.digital_signature && ku.key_encipherment && !ku.key_cert_sign);
    assert_eq!(cert.extended_key_usage.unwrap(), ["1.3.6.1.5.5.7.3.4"]);
}

#[test]
fn a_pem_file_is_not_a_certificate() {
    assert!(matches!(
        parse_certificate(&fixture("alice.pem")),
        Err(CertError::Encoding(_) | CertError::Malformed)
    ));
}

#[test]
fn ec_keys_sign_but_never_encrypt() {
    let carol = parse_certificate(&fixture("carol.der")).unwrap();
    assert_eq!(carol.key.algorithm, PublicKeyAlgorithm::EcdsaP256);
    assert_eq!(carol.addresses, ["carol@example.org"]);
    assert!(carol.can_sign && !carol.can_encrypt);
    let dave = parse_certificate(&fixture("dave.der")).unwrap();
    assert_eq!(dave.key.algorithm, PublicKeyAlgorithm::EcdsaP384);
    assert_eq!(dave.key.bits, 384);
    assert!(dave.can_sign && !dave.can_encrypt);
}

#[test]
fn weak_and_unsupported_keys_are_flagged() {
    let erin = parse_certificate(&fixture("erin-weak.der")).unwrap();
    assert_eq!(
        (erin.key.algorithm, erin.key.bits, erin.key.weak),
        (PublicKeyAlgorithm::Rsa, 1024, true)
    );
    let frank = parse_certificate(&fixture("frank-ed25519.der")).unwrap();
    assert_eq!(
        frank.key.algorithm,
        PublicKeyAlgorithm::Unsupported(UnsupportedKeyType::Ed25519)
    );
    assert!(!frank.can_sign && !frank.can_encrypt);
    let grace = parse_certificate(&fixture("grace-pss.der")).unwrap();
    assert_eq!(
        grace.key.algorithm,
        PublicKeyAlgorithm::Unsupported(UnsupportedKeyType::RsaPss)
    );
    assert_eq!(grace.key.bits, 2048);
    assert!(!grace.can_sign && !grace.can_encrypt);
}

#[test]
fn usage_extensions_decide_what_a_certificate_may_do() {
    let heidi = parse_certificate(&fixture("heidi-no-usage.der")).unwrap();
    assert!(heidi.key_usage.is_none() && heidi.extended_key_usage.is_none());
    assert!(heidi.can_sign && heidi.can_encrypt);
    let ivan = parse_certificate(&fixture("ivan-any-eku.der")).unwrap();
    assert!(ivan.can_sign && !ivan.can_encrypt);
    let judy = parse_certificate(&fixture("judy-server-auth.der")).unwrap();
    assert!(!judy.can_sign && !judy.can_encrypt);
    let ca = parse_certificate(&fixture("ca.der")).unwrap();
    assert!(!ca.can_sign && !ca.can_encrypt);
    assert!(ca.addresses.is_empty());
}

#[test]
fn a_year_9999_not_after_parses() {
    let oscar = parse_certificate(&fixture("oscar-9999.der")).unwrap();
    assert_eq!(oscar.not_after, 253_402_300_799);
}
