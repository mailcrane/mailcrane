//! Hostile input (AGENTS.md §3): arbitrary bytes and one-bit mutations of every fixture never
//! panic, and a BER fixture parses the same as its DER normalisation.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{fixture, fixtures_with, PASSWORD};
use mailcrane_smime::ber::{to_der, Limits};
use mailcrane_smime::{parse_certificate, parse_content_info, pkcs12, MAX_CMS_BYTES};
use proptest::prelude::*;

fn all_parsers(bytes: &[u8]) {
    let _ = parse_certificate(bytes);
    let _ = parse_content_info(bytes);
    let _ = pkcs12::parse(bytes, PASSWORD);
    let _ = to_der(bytes, &Limits::new(MAX_CMS_BYTES));
}

fn corpus() -> Vec<Vec<u8>> {
    [".der", ".p12"]
        .iter()
        .flat_map(|ext| fixtures_with(ext))
        // The high-iteration file is refused before any KDF; mutations that lower the count
        // would just be slow, not interesting.
        .filter(|n| n != "alice-high-iterations.p12")
        .map(|n| fixture(&n))
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        all_parsers(&bytes);
    }

    #[test]
    fn arbitrary_bytes_behind_a_sequence_header_never_panic(
        tag in prop::sample::select(vec![0x30u8, 0x31, 0x24, 0x23, 0xa0, 0x80]),
        bytes in proptest::collection::vec(any::<u8>(), 0..1024),
    ) {
        let mut input = vec![tag, 0x80];
        input.extend_from_slice(&bytes);
        all_parsers(&input);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    #[test]
    fn one_bit_flips_of_any_fixture_never_panic(index in any::<prop::sample::Index>(), bit in 0u8..8, pick in any::<prop::sample::Index>()) {
        let corpus = corpus();
        let mut input = pick.get(&corpus).clone();
        let at = index.index(input.len());
        input[at] ^= 1 << bit;
        all_parsers(&input);
    }

    #[test]
    fn truncations_of_any_fixture_never_panic(cut in any::<prop::sample::Index>(), pick in any::<prop::sample::Index>()) {
        let corpus = corpus();
        let input = pick.get(&corpus);
        all_parsers(&input[..cut.index(input.len())]);
    }
}

#[test]
fn ber_messages_parse_the_same_as_their_der_form() {
    for name in [
        "cms-signed-stream.der",
        "cms-enveloped-stream.der",
        "cms-signed-opaque.der",
    ] {
        let ber = fixture(name);
        let der = to_der(&ber, &Limits::new(MAX_CMS_BYTES)).unwrap();
        assert_eq!(
            parse_content_info(&ber).unwrap(),
            parse_content_info(&der).unwrap(),
            "{name}"
        );
        // Normalising is idempotent.
        assert_eq!(
            to_der(&der, &Limits::new(MAX_CMS_BYTES)).unwrap(),
            der,
            "{name}"
        );
    }
    let streamed = fixture("cms-signed-stream.der");
    assert_ne!(
        *to_der(&streamed, &Limits::new(MAX_CMS_BYTES)).unwrap(),
        streamed,
        "the stream fixture really is BER"
    );
}

#[test]
fn every_certificate_fixture_is_already_der() {
    for name in fixtures_with(".der")
        .into_iter()
        .filter(|n| !n.starts_with("cms-"))
    {
        let der = fixture(&name);
        assert_eq!(
            *to_der(&der, &Limits::new(MAX_CMS_BYTES)).unwrap(),
            der,
            "{name}"
        );
        assert_eq!(parse_certificate(&der).unwrap().der, der, "{name}");
    }
}
