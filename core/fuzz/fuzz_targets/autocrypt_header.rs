//! Feeds arbitrary bytes to the Autocrypt Level 1 header reader (#528): the message's
//! `Autocrypt` and `Autocrypt-Gossip` fields, each value's attribute parser, the base64 key
//! data and the minimal key built from it, and the header written back. Any panic or hang is a
//! finding; a refused header is a correct answer.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use mailcrane_pgp::{format_autocrypt, minimal_key, parse_autocrypt, HeaderKind};

/// A fixed time, so a run doesn't depend on the clock.
const NOW: i64 = 1_800_000_000;

fn check(kind: HeaderKind, value: &str) {
    let Ok(header) = parse_autocrypt(kind, value) else {
        return;
    };
    let key = minimal_key(&header.keydata, &header.addr, NOW).unwrap_or(header.keydata);
    if let Ok(field) = format_autocrypt(kind, &header.addr, header.prefer_encrypt, &key) {
        // What's written parses back.
        if let Some((_, value)) = field.split_once(':') {
            let _ = parse_autocrypt(kind, value);
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if let Ok(fields) = mailcrane_mime::autocrypt::autocrypt_fields(data) {
        for value in &fields.autocrypt {
            check(HeaderKind::Autocrypt, value);
        }
        for value in &fields.gossip {
            check(HeaderKind::Gossip, value);
        }
    }
    // The value parser on its own, without the MIME layer in front.
    if let Ok(text) = std::str::from_utf8(data) {
        check(HeaderKind::Autocrypt, text);
    }
});
