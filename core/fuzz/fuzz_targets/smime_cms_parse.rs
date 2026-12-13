//! Feeds arbitrary bytes, BER included, to the CMS ContentInfo reader (#665, ADR 0015), and
//! parses every certificate a SignedData carries. Any panic or hang is a finding.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use mailcrane_smime::CmsContent;

fuzz_target!(|data: &[u8]| {
    if let Ok(CmsContent::Signed(signed)) = mailcrane_smime::parse_content_info(data) {
        for cert in &signed.certificates {
            let _ = mailcrane_smime::parse_certificate(cert);
        }
    }
});
