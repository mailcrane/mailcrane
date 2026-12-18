//! Feeds arbitrary mail to the S/MIME structure finder (#667, RFC 8551 §3), then each CMS it
//! finds to the reader and to signature verification (no keys: nothing is decrypted). Any
//! panic, hang or runaway allocation is a finding; an `Err` is a correct answer to garbage.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use mailcrane_mime::protected::{protection, Protection};

fuzz_target!(|data: &[u8]| {
    match protection(data) {
        Ok(Protection::SmimeSigned(signed)) => {
            let _ = mailcrane_smime::verify_detached(&signed.signature, &signed.signed);
        }
        Ok(Protection::SmimeOpaque(cms)) => {
            let _ = mailcrane_smime::verify_opaque(&cms.cms);
        }
        Ok(Protection::SmimeEnveloped(cms)) => {
            let _ = mailcrane_smime::parse_content_info(&cms.cms);
        }
        _ => {}
    }
});
