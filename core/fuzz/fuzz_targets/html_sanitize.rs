//! Runs the HTML sanitiser on arbitrary input. The sanitiser only accepts HTML
//! that came out of the MIME parser, so the input is wrapped in a minimal
//! `text/html` message first. The reader's quote split runs on it too. Any
//! panic or hang is a finding.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use mailcrane_mime::{parse_message, sanitize_html, split_html_quote, SanitizeOptions};

const HEADER: &[u8] = b"Content-Type: text/html; charset=utf-8\r\n\r\n";

fn cid_url(id: &str) -> String {
    format!("mailcrane-cid://fuzz/{id}")
}

fuzz_target!(|data: &[u8]| {
    let html = String::from_utf8_lossy(data);
    let mut raw = Vec::with_capacity(HEADER.len() + html.len());
    raw.extend_from_slice(HEADER);
    raw.extend_from_slice(html.as_bytes());
    let Ok(message) = parse_message(&raw) else {
        return;
    };
    let Some(html) = message.text_html.as_ref() else {
        return;
    };
    // The reader's quote split (#1376). With no quote the rest is the whole body, already sanitised
    // below, so the parts are sanitised only when there is one: sanitising the body again doubled the
    // cost of a work-budget input past libFuzzer's timeout.
    let (rest, quote) = split_html_quote(html);
    for allow_remote_content in [false, true] {
        let opts = SanitizeOptions {
            allow_remote_content,
            cid_url,
        };
        let _ = sanitize_html(html, &opts);
        if let Some(quote) = &quote {
            let _ = sanitize_html(&rest, &opts);
            let _ = sanitize_html(quote, &opts);
        }
    }
});
