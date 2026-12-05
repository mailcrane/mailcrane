//! Limits and property tests.

use mailcrane_mime::{limits, looks_like_html, parse_message, MimeError};
use proptest::prelude::*;
use std::time::{Duration, Instant};

fn nested_multipart(depth: usize) -> Vec<u8> {
    let mut s = String::from("Subject: deep\r\n");
    for i in 0..depth {
        s.push_str(&format!(
            "Content-Type: multipart/mixed; boundary=\"b{i}\"\r\n\r\n--b{i}\r\n"
        ));
    }
    s.push_str("Content-Type: text/plain\r\n\r\nleaf\r\n");
    for i in (0..depth).rev() {
        s.push_str(&format!("--b{i}--\r\n"));
    }
    s.into_bytes()
}

fn many_parts(n: usize) -> Vec<u8> {
    let mut s =
        String::from("Subject: wide\r\nContent-Type: multipart/mixed; boundary=\"w\"\r\n\r\n");
    for i in 0..n {
        s.push_str(&format!(
            "--w\r\nContent-Type: text/plain\r\n\r\npart {i}\r\n"
        ));
    }
    s.push_str("--w--\r\n");
    s.into_bytes()
}

#[test]
fn depth_at_limit_is_accepted() {
    assert!(parse_message(&nested_multipart(limits::MAX_DEPTH)).is_ok());
}

#[test]
fn depth_over_limit_is_too_deep() {
    assert_eq!(
        parse_message(&nested_multipart(limits::MAX_DEPTH + 1)),
        Err(MimeError::TooDeep)
    );
    assert_eq!(
        parse_message(&nested_multipart(500)),
        Err(MimeError::TooDeep)
    );
}

#[test]
fn nested_messages_over_limit_are_too_deep() {
    let mut s = String::new();
    for _ in 0..40 {
        s.push_str("Content-Type: message/rfc822\r\n\r\n");
    }
    s.push_str("Subject: x\r\n\r\nbody\r\n");
    assert_eq!(parse_message(s.as_bytes()), Err(MimeError::TooDeep));
}

#[test]
fn parts_at_limit_are_accepted() {
    // 999 leaves + the multipart container = 1000 parts.
    assert!(parse_message(&many_parts(limits::MAX_PARTS - 1)).is_ok());
}

#[test]
fn parts_over_limit_are_too_many() {
    assert_eq!(
        parse_message(&many_parts(limits::MAX_PARTS)),
        Err(MimeError::TooManyParts)
    );
    assert_eq!(
        parse_message(&many_parts(5000)),
        Err(MimeError::TooManyParts)
    );
}

#[test]
fn input_over_limit_is_too_large() {
    let big = vec![b'a'; limits::MAX_INPUT_BYTES + 1];
    assert_eq!(parse_message(&big), Err(MimeError::TooLarge));
}

#[test]
fn empty_input_is_an_error_not_a_panic() {
    assert!(parse_message(b"").is_err());
}

fn no_bad_chars(s: &str) -> bool {
    !s.contains(['\r', '\n', '\0'])
}

fn all_header_values_clean(m: &mailcrane_mime::ParsedMessage) -> bool {
    let addrs = [&m.from, &m.sender, &m.reply_to, &m.to, &m.cc, &m.bcc];
    addrs.iter().all(|list| {
        list.iter()
            .all(|a| no_bad_chars(&a.email) && a.name.as_deref().is_none_or(no_bad_chars))
    }) && m.subject.as_deref().is_none_or(no_bad_chars)
        && m.message_id.as_deref().is_none_or(no_bad_chars)
        && m.in_reply_to.iter().all(|s| no_bad_chars(s))
        && m.references.iter().all(|s| no_bad_chars(s))
        && m.list_unsubscribe.as_deref().is_none_or(no_bad_chars)
        && m.list_unsubscribe_post.as_deref().is_none_or(no_bad_chars)
        && m.attachments.iter().all(|a| {
            no_bad_chars(&a.mime_type)
                && a.filename.as_deref().is_none_or(no_bad_chars)
                && a.content_id.as_deref().is_none_or(no_bad_chars)
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn arbitrary_bytes_never_panic_and_are_fast(bytes in proptest::collection::vec(any::<u8>(), 0..65536)) {
        let start = Instant::now();
        let _ = parse_message(&bytes);
        // A hang guard per case; the linear-growth tests are the oracle (#673).
        prop_assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn arbitrary_header_bytes_never_leak_cr_lf_nul(
        subject in proptest::collection::vec(any::<u8>(), 0..300),
        from in proptest::collection::vec(any::<u8>(), 0..300),
        other in proptest::collection::vec(any::<u8>(), 0..300),
    ) {
        let mut msg = Vec::new();
        for (name, value) in [
            ("Subject", &subject), ("From", &from), ("To", &other), ("Cc", &other),
            ("Reply-To", &from), ("Sender", &from), ("Bcc", &other),
            ("Message-ID", &other), ("In-Reply-To", &other), ("References", &other),
            ("List-Unsubscribe", &other), ("List-Unsubscribe-Post", &other),
        ] {
            msg.extend_from_slice(name.as_bytes());
            msg.extend_from_slice(b": ");
            msg.extend_from_slice(value);
            msg.extend_from_slice(b"\r\n");
        }
        msg.extend_from_slice(b"\r\nbody");
        if let Ok(m) = parse_message(&msg) {
            prop_assert!(all_header_values_clean(&m));
        }
    }

    #[test]
    fn encoded_word_injection_is_clean(hex in "[0-9A-F]{2}", tail in "[a-z]{0,10}") {
        let msg = format!("Subject: =?UTF-8?Q?a=0D=0A=00={hex}{tail}?=\r\nFrom: =?UTF-8?Q?x=0D=0A?= <a@example.org>\r\n\r\nbody");
        if let Ok(m) = parse_message(msg.as_bytes()) {
            prop_assert!(all_header_values_clean(&m));
        }
    }
}

/// The fastest of three parses of `bytes`.
fn fastest_parse(bytes: &[u8]) -> Duration {
    (0..3)
        .map(|_| {
            let start = Instant::now();
            let _ = parse_message(bytes);
            start.elapsed()
        })
        .min()
        .unwrap_or_default()
}

/// Parsing `make(n)` grows about linearly with `n`, up to 1 MiB. A ratio measured on one machine, not
/// a wall-clock bound that a loaded runner can miss (#673): 16 times the bytes may take at most 64
/// times as long (quadratic work takes 256 times), plus 20 ms for timer noise on the small input.
/// The 30 s bound is only a hang guard.
fn assert_about_linear(make: impl Fn(usize) -> Vec<u8>) {
    let small = make(64 * 1024);
    let big = make(1024 * 1024);
    let _ = parse_message(&small);
    let took_small = fastest_parse(&small);
    let took_big = fastest_parse(&big);
    assert!(
        took_big < took_small * 64 + Duration::from_millis(20),
        "64 KiB: {took_small:?}, 1 MiB: {took_big:?}"
    );
    assert!(took_big < Duration::from_secs(30), "{took_big:?}");
}

#[test]
fn one_mebibyte_of_junk_is_fast() {
    assert_about_linear(|len| {
        (0..u32::try_from(len).unwrap_or(u32::MAX))
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect()
    });
}

#[test]
fn one_mebibyte_of_mime_boundaries_is_fast() {
    assert_about_linear(|len| {
        let mut s = String::from(
            "Content-Type: multipart/mixed; boundary=\"x\"

",
        );
        while s.len() < len {
            s.push_str(
                "--x
Content-Type: multipart/mixed; boundary=\"x\"

",
            );
        }
        s.into_bytes()
    });
}

/// #1530: an HTML body goes through `html_to_lines` for the snippet and the
/// plain text, and for the sanitiser's fallback. On the hostile shape (1,000
/// levels, then cheap tags) it grows about linearly up to 4 MiB: 16 times the
/// bytes may take at most 64 times as long (see [`assert_about_linear`]).
#[test]
fn four_mebibytes_of_tags_under_deep_nesting_parse_in_linear_time() {
    let make = |len: usize| {
        let mut s = String::from("Content-Type: text/html; charset=utf-8\r\n\r\n");
        s.push_str(&"<div>".repeat(1000));
        s.push('x');
        while s.len() < len {
            s.push_str("</p><li>y<br>");
        }
        s.into_bytes()
    };
    let small = make(256 * 1024);
    let big = make(4 * 1024 * 1024);
    let _ = parse_message(&small);
    let took_small = fastest_parse(&small);
    let took_big = fastest_parse(&big);
    assert!(
        took_big < took_small * 64 + Duration::from_millis(20),
        "256 KiB: {took_small:?}, 4 MiB: {took_big:?}"
    );
    assert!(took_big < Duration::from_secs(30), "{took_big:?}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// #391: HTML-only bodies made of tag-like fragments go through the
    /// block-spacing pass before `html_to_text`. It never panics, stays
    /// fast, and the snippet keeps single spaces and its length cap.
    #[test]
    fn html_only_bodies_give_a_clean_snippet(
        body in "(<(/)?(p|div|h1|br|li|td|b|span|a|pre|x)[ /]?>|[a-z ]{0,8}|<|>|/|&amp;){0,400}",
    ) {
        let mut msg = b"From: a@example.org\r\nContent-Type: text/html; charset=utf-8\r\n\r\n".to_vec();
        msg.extend_from_slice(body.as_bytes());
        let start = Instant::now();
        if let Ok(m) = parse_message(&msg) {
            prop_assert!(!m.snippet.contains("  "), "{:?}", m.snippet);
            prop_assert!(m.snippet.chars().count() <= 200);
            prop_assert!(m.snippet == m.snippet.trim());
        }
        // A hang guard per case; the linear-growth tests are the oracle (#673).
        prop_assert!(start.elapsed() < Duration::from_secs(10));
    }

    /// #1232: the HTML check never panics, and text that doesn't start
    /// with `<` (after whitespace and a byte-order mark) is never HTML.
    #[test]
    fn only_text_starting_with_a_tag_looks_like_html(text in "\\PC{0,40}") {
        let starts_with_tag = text
            .trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
            .starts_with('<');
        prop_assert!(starts_with_tag || !looks_like_html(&text), "{:?}", text);
    }
}
