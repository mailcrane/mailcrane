//! Feeds arbitrary bytes to the OpenPGP structure finder (#526): RFC 3156
//! PGP/MIME and inline armor. Any panic, hang or runaway allocation is a
//! finding; `Protection::None` or an `Err` is a correct answer to garbage.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = mailcrane_mime::protected::protection(data);
});
