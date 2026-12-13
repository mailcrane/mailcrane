//! Feeds arbitrary bytes to the PKCS #12 importer (#665, ADR 0015), with the seed files'
//! password and with an empty one. Any panic, hang or runaway allocation is a finding; the
//! iteration cap keeps one input well under the 10-second hang limit.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = mailcrane_smime::pkcs12::parse(data, "fixture-password");
    let _ = mailcrane_smime::pkcs12::parse(data, "");
});
