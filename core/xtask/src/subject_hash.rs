//! The file name Android's user CA store gives a certificate (#1515):
//! OpenSSL's `subject_hash_old`, the MD5 of the certificate's subject name
//! (its DER encoding), first four bytes read as a little-endian `u32`, in
//! eight lower-case hex digits. The store keeps each CA as
//! `/data/misc/user/0/cacerts-added/<hash>.<n>`.
//!
//! xtask has no dependencies, so the DER walk, MD5 (RFC 1321) and the
//! base64 of a PEM file are the few lines each needs here. MD5 only names a
//! file, as OpenSSL's old hash does; nothing relies on it for security.

/// `openssl x509 -subject_hash_old` of a DER certificate, or `None` if it
/// isn't one.
pub fn subject_hash_old(cert_der: &[u8]) -> Option<String> {
    let digest = md5(subject(cert_der)?);
    let first = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);
    Some(format!("{first:08x}"))
}

/// The whole subject element (tag, length and content) of an X.509
/// certificate (RFC 5280 §4.1): Certificate is a SEQUENCE whose first
/// element, TBSCertificate, is a SEQUENCE of an optional `[0]` version, the
/// serial number, the signature algorithm, the issuer, the validity and
/// then the subject.
fn subject(cert_der: &[u8]) -> Option<&[u8]> {
    let (_, certificate, _) = element(cert_der, SEQUENCE)?;
    let (_, tbs, _) = element(certificate, SEQUENCE)?;
    let mut rest = tbs;
    if rest.first() == Some(&VERSION_TAG) {
        rest = element(rest, VERSION_TAG)?.2;
    }
    let (_, _, rest) = element(rest, INTEGER)?; // serialNumber
    let (_, _, rest) = element(rest, SEQUENCE)?; // signature
    let (_, _, rest) = element(rest, SEQUENCE)?; // issuer
    let (_, _, rest) = element(rest, SEQUENCE)?; // validity
    let (whole, _, _) = element(rest, SEQUENCE)?; // subject
    Some(whole)
}

const SEQUENCE: u8 = 0x30;
const INTEGER: u8 = 0x02;
/// `[0] EXPLICIT Version`, context-specific and constructed.
const VERSION_TAG: u8 = 0xa0;

/// Splits the DER element with tag `tag` at the start of `input` into the
/// whole element, its content, and what follows it. Definite lengths only,
/// as DER requires (X.690 §10.1).
fn element(input: &[u8], tag: u8) -> Option<(&[u8], &[u8], &[u8])> {
    if *input.first()? != tag {
        return None;
    }
    let first = *input.get(1)?;
    let (len, header) = if first < 0x80 {
        (usize::from(first), 2)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 {
            return None;
        }
        let bytes = input.get(2..2 + count)?;
        let len = bytes
            .iter()
            .fold(0usize, |len, &b| (len << 8) | usize::from(b));
        (len, 2 + count)
    };
    let end = header.checked_add(len)?;
    let whole = input.get(..end)?;
    Some((whole, whole.get(header..)?, input.get(end..)?))
}

/// The certificate in `bytes`, which is either DER or one PEM
/// `CERTIFICATE` block (RFC 7468 §5), as DER.
pub fn certificate_der(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.first() == Some(&SEQUENCE) {
        return Some(bytes.to_vec());
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let start = text.find("-----BEGIN CERTIFICATE-----")? + "-----BEGIN CERTIFICATE-----".len();
    let end = start + text.get(start..)?.find("-----END CERTIFICATE-----")?;
    base64(text.get(start..end)?)
}

/// Standard base64 (RFC 4648 §4), skipping whitespace; `None` on any other
/// character.
fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0;
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

/// Per-round shift amounts (RFC 1321 §3.4).
const SHIFTS: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, //
    5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, //
    4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, //
    6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

/// `T[i]`, the integer part of `4294967296 * abs(sin(i + 1))` (RFC 1321
/// §3.4).
const SINES: [u32; 64] = [
    0xd76a_a478,
    0xe8c7_b756,
    0x2420_70db,
    0xc1bd_ceee,
    0xf57c_0faf,
    0x4787_c62a,
    0xa830_4613,
    0xfd46_9501,
    0x6980_98d8,
    0x8b44_f7af,
    0xffff_5bb1,
    0x895c_d7be,
    0x6b90_1122,
    0xfd98_7193,
    0xa679_438e,
    0x49b4_0821,
    0xf61e_2562,
    0xc040_b340,
    0x265e_5a51,
    0xe9b6_c7aa,
    0xd62f_105d,
    0x0244_1453,
    0xd8a1_e681,
    0xe7d3_fbc8,
    0x21e1_cde6,
    0xc337_07d6,
    0xf4d5_0d87,
    0x455a_14ed,
    0xa9e3_e905,
    0xfcef_a3f8,
    0x676f_02d9,
    0x8d2a_4c8a,
    0xfffa_3942,
    0x8771_f681,
    0x6d9d_6122,
    0xfde5_380c,
    0xa4be_ea44,
    0x4bde_cfa9,
    0xf6bb_4b60,
    0xbebf_bc70,
    0x289b_7ec6,
    0xeaa1_27fa,
    0xd4ef_3085,
    0x0488_1d05,
    0xd9d4_d039,
    0xe6db_99e5,
    0x1fa2_7cf8,
    0xc4ac_5665,
    0xf429_2244,
    0x432a_ff97,
    0xab94_23a7,
    0xfc93_a039,
    0x655b_59c3,
    0x8f0c_cc92,
    0xffef_f47d,
    0x8584_5dd1,
    0x6fa8_7e4f,
    0xfe2c_e6e0,
    0xa301_4314,
    0x4e08_11a1,
    0xf753_7e82,
    0xbd3a_f235,
    0x2ad7_d2bb,
    0xeb86_d391,
];

/// MD5 (RFC 1321).
pub(crate) fn md5(input: &[u8]) -> [u8; 16] {
    let mut state: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    let mut message = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_le_bytes());
    // The padding makes the length a multiple of 64, so nothing is left.
    for block in message.as_chunks::<64>().0 {
        let mut words = [0u32; 16];
        for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_le_bytes(*bytes);
        }
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let rotated = a
                .wrapping_add(f)
                .wrapping_add(SINES[i])
                .wrapping_add(words[g])
                .rotate_left(SHIFTS[i]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(rotated);
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(v);
        }
    }
    let mut digest = [0u8; 16];
    for (out, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *out = word.to_le_bytes();
    }
    digest
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The test suite of RFC 1321 §A.5.
    #[test]
    fn md5_matches_the_rfc_test_suite() {
        let cases = [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("a", "0cc175b9c0f1b6a831c399e269772661"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
            (
                "abcdefghijklmnopqrstuvwxyz",
                "c3fcd3d76192e4007dfb496cca67e13b",
            ),
            (
                "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
                "d174ab98d277d9f5a5611c2c9f419d9f",
            ),
            (
                "12345678901234567890123456789012345678901234567890123456789012345678901234567890",
                "57edf4a22be3c955ac49da2e2107b67a",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(hex(&md5(input.as_bytes())), want, "{input:?}");
        }
    }

    /// A P-256 test CA made for this test with OpenSSL 3.5.7:
    ///
    /// ```text
    /// openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
    ///   -keyout /dev/null -days 3650 -subj "/C=US/O=Example Org Test \
    ///   Certificates For Mailcrane/OU=Dev mail subject hash fixture with a \
    ///   long name/CN=Mailcrane test CA example.org" -out ca.pem
    /// openssl x509 -in ca.pem -subject_hash_old -noout   # 4588cdb0
    /// ```
    ///
    /// Its subject is longer than 127 bytes, so its length takes the long
    /// form. The key was thrown away.
    pub const TEST_CA_PEM: &str = "\
-----BEGIN CERTIFICATE-----
MIICnzCCAkWgAwIBAgIUW1frdJ4gC+UvuP46OEwCXa7oWUwwCgYIKoZIzj0EAwIw
gaQxCzAJBgNVBAYTAlVTMTQwMgYDVQQKDCtFeGFtcGxlIE9yZyBUZXN0IENlcnRp
ZmljYXRlcyBGb3IgTWFpbGNyYW5lMTcwNQYDVQQLDC5EZXYgbWFpbCBzdWJqZWN0
IGhhc2ggZml4dHVyZSB3aXRoIGEgbG9uZyBuYW1lMSYwJAYDVQQDDB1NYWlsY3Jh
bmUgdGVzdCBDQSBleGFtcGxlLm9yZzAeFw0yNjEyMTAwOTQyMjBaFw0zNjEyMDcw
OTQyMjBaMIGkMQswCQYDVQQGEwJVUzE0MDIGA1UECgwrRXhhbXBsZSBPcmcgVGVz
dCBDZXJ0aWZpY2F0ZXMgRm9yIE1haWxjcmFuZTE3MDUGA1UECwwuRGV2IG1haWwg
c3ViamVjdCBoYXNoIGZpeHR1cmUgd2l0aCBhIGxvbmcgbmFtZTEmMCQGA1UEAwwd
TWFpbGNyYW5lIHRlc3QgQ0EgZXhhbXBsZS5vcmcwWTATBgcqhkjOPQIBBggqhkjO
PQMBBwNCAATJzWFP1Ou7M7SUFD95t8HSk1EM3jbNfHZTmn0LIntwxfh158eDBume
WH02QsswaRuHtIN/p9mStSmUuhZZXTr5o1MwUTAdBgNVHQ4EFgQUemc2w8KW3lU9
9e+Mkn5nCOvC4ZEwHwYDVR0jBBgwFoAUemc2w8KW3lU99e+Mkn5nCOvC4ZEwDwYD
VR0TAQH/BAUwAwEB/zAKBggqhkjOPQQDAgNIADBFAiEAvqcsRCwjWasxYs64I/WY
i/CvIQfeoPn8+wAIq86YSc8CIA0FOSbbyGMZ7ROqNb4Ig55oQjHA5m+BfH/xdSAF
ZILZ
-----END CERTIFICATE-----
";

    #[test]
    fn the_subject_hash_is_openssls_subject_hash_old() {
        let der = certificate_der(TEST_CA_PEM.as_bytes()).expect("pem");
        assert_eq!(der.len(), 675, "the whole certificate decoded");
        assert_eq!(subject_hash_old(&der).as_deref(), Some("4588cdb0"));
        // DER in, the same answer.
        assert_eq!(certificate_der(&der), Some(der.clone()));
    }

    #[test]
    fn not_a_certificate_has_no_hash() {
        assert_eq!(subject_hash_old(b""), None);
        assert_eq!(subject_hash_old(b"not a certificate"), None);
        // A SEQUENCE whose length runs past the end.
        assert_eq!(subject_hash_old(&[0x30, 0x82, 0x10, 0x00, 0x30]), None);
        assert_eq!(
            certificate_der(b"-----BEGIN CERTIFICATE-----\n!!\n-----END CERTIFICATE-----"),
            None
        );
    }
}
