//! Feeds arbitrary bytes to the S/MIME certificate parser (#665, ADR 0015), then to the
//! SMIMECapabilities reader. Any panic or hang is a finding; a refused certificate is a
//! correct answer.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(cert) = mailcrane_smime::parse_certificate(data) {
        for address in &cert.addresses {
            let _ = mailcrane_smime::is_valid_address(address);
        }
    }
    let _ = mailcrane_smime::parse_smime_capabilities(data);
});
