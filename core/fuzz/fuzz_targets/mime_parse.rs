//! Feeds arbitrary bytes to the MIME parser. Any panic, hang or runaway
//! allocation is a finding; an `Err` is a correct answer to garbage.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = mailcrane_mime::parse_message(data);
    // The one-pass part readers decode every part (#1372, #1377).
    let _ = mailcrane_mime::attachments_of(data);
    let _ = mailcrane_mime::inline_parts(data);
});
