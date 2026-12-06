//! Limits and property tests.

use mailcrane_mime::{
    attachment_part, attachments_of, inline_part, inline_parts, inline_parts_capped,
    inline_parts_where, limits, looks_like_html, parse_message, Disposition, MimeError,
    ParsedMessage,
};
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
        // #1661: Delivered-To is read from the same untrusted header.
        if let Ok(list) = mailcrane_mime::delivered_to(&bytes) {
            prop_assert!(list.len() <= 16);
            prop_assert!(list.iter().all(|a| !a.chars().any(char::is_control)));
        }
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

    /// #1246: plain text that doesn't look like HTML is quoted and indexed
    /// exactly as written, and never shown as HTML.
    #[test]
    fn readable_text_of_plain_text_is_the_text(
        text in "(\\PC|\\s|<|>|<html|<body){0,200}",
        with_html in any::<bool>(),
    ) {
        prop_assume!(!looks_like_html(&text));
        let m = ParsedMessage {
            text_plain: Some(text.clone()),
            ..ParsedMessage::default()
        };
        prop_assert_eq!(m.readable_text(), Some(text));
        prop_assert!(m.html_or_plain_html().is_none());
        if with_html {
            let both = parse_message(
                b"Content-Type: multipart/alternative; boundary=b\r\n\r\n--b\r\n\
                  Content-Type: text/html\r\n\r\n<p>x</p>\r\n--b--\r\n",
            );
            if let Ok(mut both) = both {
                both.text_plain = m.text_plain.clone();
                prop_assert_eq!(both.readable_text(), m.text_plain.clone());
            }
        }
    }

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

/// The fastest of three runs of `f` on `bytes`.
fn fastest<T>(bytes: &[u8], f: impl Fn(&[u8]) -> T) -> Duration {
    (0..3)
        .map(|_| {
            let start = Instant::now();
            let _ = f(bytes);
            start.elapsed()
        })
        .min()
        .unwrap_or_default()
}

/// A `multipart/<kind>` message of about 4 MiB: one large text part, then
/// 990 small parts, each written by `part(i)` (headers and body, no
/// boundary line).
fn four_mebibytes_with_990_parts(kind: &str, part: impl Fn(usize) -> String) -> Vec<u8> {
    let mut s = format!(
        "Subject: many\r\nContent-Type: multipart/{kind}; boundary=\"m\"\r\n\r\n--m\r\nContent-Type: text/plain\r\n\r\n",
    );
    let line = "the quick brown fox jumps over the lazy dog, again and again\r\n";
    while s.len() < 4 * 1024 * 1024 {
        s.push_str(line);
    }
    for i in 0..990 {
        s.push_str("--m\r\n");
        s.push_str(&part(i));
    }
    s.push_str("--m--\r\n");
    s.into_bytes()
}

/// `f` costs about one parse of `raw`: at most 10 times the fastest
/// `parse_message` of the same bytes, plus 200 ms for a busy runner (#1555
/// review). A parse per part would cost 990 times. A ratio, not a
/// wall-clock bound (#673); the 30 s bound is only a hang guard.
fn assert_about_one_parse<T>(raw: &[u8], what: &str, f: impl Fn(&[u8]) -> T) {
    let _ = parse_message(raw);
    let parse = fastest(raw, parse_message);
    let took = fastest(raw, f);
    assert!(
        took < parse * 10 + Duration::from_millis(200),
        "{what}: {took:?}, parse_message: {parse:?}"
    );
    assert!(took < Duration::from_secs(30), "{took:?}");
}

/// #1372: forwarding with 990 attachments parses the original once, not
/// once per attachment.
#[test]
fn attachments_of_four_mebibytes_with_990_attachments_costs_one_parse() {
    let raw = four_mebibytes_with_990_parts("mixed", |i| {
        format!(
            "Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"f{i}.bin\"\r\n\r\nx{i}\r\n"
        )
    });
    assert_eq!(attachments_of(&raw).map(|a| a.len()), Ok(990));
    assert_about_one_parse(&raw, "attachments_of", attachments_of);
}

/// #1377: every `cid:` image of a message comes from one parse. In
/// `multipart/related`, as `cid:` images are sent: in `multipart/mixed`
/// mail-parser can file an inline image under the body only (RFC 8621
/// body lists), outside `attachments()`, so `inline_part` never served
/// those either.
#[test]
fn inline_parts_four_mebibytes_with_990_images_costs_one_parse() {
    let raw = four_mebibytes_with_990_parts("related", |i| {
        format!(
            "Content-Type: image/png\r\nContent-Disposition: inline\r\nContent-ID: <img{i}@example.org>\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n"
        )
    });
    assert_eq!(inline_parts(&raw).map(|p| p.len()), Ok(990));
    assert_about_one_parse(&raw, "inline_parts", inline_parts);
}

/// #1555 review: a large attachment with a Content-ID (Apple Mail gives
/// every part one) is left out by type before it is copied, and `keep` is
/// asked once per id, in message order.
#[test]
fn inline_parts_where_leaves_out_a_big_attachment_by_type() {
    let pdf =
        "QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFB\r\n".repeat(64 * 1024);
    let raw = format!(
        "Subject: x\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/related; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:logo@example.org\">\r\n\
         --b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment\r\n\
         Content-ID: <doc@example.org>\r\nContent-Transfer-Encoding: base64\r\n\r\n\
         {pdf}--b\r\nContent-Type: image/png\r\nContent-Disposition: inline\r\n\
         Content-ID: <logo@example.org>\r\nContent-Transfer-Encoding: base64\r\n\r\n\
         iVBORw0KGgo=\r\n--b--\r\n"
    );
    let asked = std::cell::RefCell::new(Vec::new());
    let images = inline_parts_where(raw.as_bytes(), |t| {
        asked.borrow_mut().push(t.to_owned());
        t.starts_with("image/")
    })
    .map(|all| {
        all.into_iter()
            .map(|(id, p)| (id, p.mime_type, p.bytes))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        images,
        Ok(vec![(
            "logo@example.org".to_owned(),
            "image/png".to_owned(),
            b"\x89PNG\r\n\x1a\n".to_vec()
        )])
    );
    assert_eq!(asked.into_inner(), ["application/pdf", "image/png"]);
    // Without a filter the PDF is there too.
    assert_eq!(inline_parts(raw.as_bytes()).map(|all| all.len()), Ok(2));
}

#[test]
fn attachments_of_and_inline_parts_keep_the_limits() {
    // The top-level multipart is a part too, so `many_parts(MAX_PARTS)`
    // is already one over: both sides of the line, as `parse_message` sees it.
    for raw in [
        many_parts(limits::MAX_PARTS - 1),
        many_parts(limits::MAX_PARTS),
        many_parts(limits::MAX_PARTS + 1),
    ] {
        let expected = parse_message(&raw).map(|_| ());
        assert_eq!(attachments_of(&raw).map(|_| ()), expected);
        assert_eq!(inline_parts(&raw).map(|_| ()), expected);
    }
    let too_many = many_parts(limits::MAX_PARTS + 1);
    assert_eq!(attachments_of(&too_many), Err(MimeError::TooManyParts));
    assert_eq!(inline_parts(&too_many), Err(MimeError::TooManyParts));
    let deep = nested_multipart(limits::MAX_DEPTH + 1);
    assert_eq!(attachments_of(&deep), Err(MimeError::TooDeep));
    assert_eq!(inline_parts(&deep), Err(MimeError::TooDeep));
    let big = vec![b'a'; limits::MAX_INPUT_BYTES + 1];
    assert_eq!(attachments_of(&big), Err(MimeError::TooLarge));
    assert_eq!(inline_parts(&big), Err(MimeError::TooLarge));
    assert_eq!(attachments_of(b""), Err(MimeError::Empty));
    assert_eq!(inline_parts(b""), Err(MimeError::Empty));
}

/// One generated part: (disposition 0 none / 1 inline / 2 attachment,
/// file name, Content-ID index or none, body kind, body text).
type GenPart = (u8, Option<String>, Option<u8>, u8, String);

fn gen_part() -> impl Strategy<Value = GenPart> {
    (
        0u8..3,
        proptest::option::of("[a-zA-Z0-9 ._-]{0,12}"),
        proptest::option::of(0u8..6),
        0u8..4,
        "[a-zA-Z0-9+/=]{0,40}",
    )
}

/// A multipart message from generated parts: random dispositions, names
/// (repeated or none), Content-IDs (repeated or none), types, and base64,
/// broken base64, 7-bit, or a nested message with an attachment of its own.
fn gen_message(kind: &str, parts: &[GenPart]) -> Vec<u8> {
    let mut s = format!("Subject: gen\r\nContent-Type: multipart/{kind}; boundary=\"g\"\r\n\r\n");
    s.push_str("--g\r\nContent-Type: text/html\r\n\r\n<p>hi <img src=\"cid:c0\"></p>\r\n");
    for (disposition, name, cid, body_kind, body) in parts {
        s.push_str("--g\r\n");
        let (ctype, encoding, text) = match body_kind {
            0 => ("image/png", "base64", body.clone()),
            1 => ("image/svg+xml", "base64", format!("{body}@@!!")),
            2 => ("application/pdf", "7bit", body.clone()),
            _ => (
                "message/rfc822",
                "7bit",
                format!(
                    "Subject: inner\r\nContent-Type: multipart/mixed; boundary=\"i\"\r\n\r\n--i\r\nContent-Type: text/plain\r\n\r\ninner\r\n--i\r\nContent-Type: application/zip\r\nContent-Disposition: attachment; filename=\"inner.zip\"\r\nContent-ID: <c1>\r\n\r\n{body}\r\n--i--\r\n"
                ),
            ),
        };
        match name {
            // No Content-Disposition: the name only as a `name=` parameter.
            Some(n) if *disposition == 0 => {
                s.push_str(&format!("Content-Type: {ctype}; name=\"{n}\"\r\n"));
            }
            _ => s.push_str(&format!("Content-Type: {ctype}\r\n")),
        }
        let filename = name
            .as_ref()
            .map(|n| format!("; filename=\"{n}\""))
            .unwrap_or_default();
        match disposition {
            1 => s.push_str(&format!("Content-Disposition: inline{filename}\r\n")),
            2 => s.push_str(&format!("Content-Disposition: attachment{filename}\r\n")),
            _ => {}
        }
        if let Some(c) = cid {
            s.push_str(&format!("Content-ID: <c{c}>\r\n"));
        }
        s.push_str(&format!(
            "Content-Transfer-Encoding: {encoding}\r\n\r\n{text}\r\n"
        ));
    }
    s.push_str("--g--\r\n");
    s.into_bytes()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// #1372: `attachments_of` gives what the per-part API gives:
    /// `parse_message`'s attachment parts, each through `attachment_part`.
    #[test]
    fn attachments_of_equals_the_per_part_api(
        mixed in any::<bool>(),
        parts in proptest::collection::vec(gen_part(), 0..40),
    ) {
        let raw = gen_message(if mixed { "mixed" } else { "related" }, &parts);
        let reference = parse_message(&raw).and_then(|parsed| {
            let mut out = Vec::new();
            for info in parsed
                .attachments
                .iter()
                .filter(|a| a.disposition == Disposition::Attachment)
            {
                if let Some(a) = attachment_part(&raw, &info.part_id)? {
                    out.push(a);
                }
            }
            Ok(out)
        });
        prop_assert_eq!(attachments_of(&raw), reference);
    }

    /// #1609: every file `parse_message` lists, inline or attached, is
    /// listed once and can be saved through `attachment_part`.
    #[test]
    fn every_listed_file_is_listed_once_and_can_be_saved(
        mixed in any::<bool>(),
        parts in proptest::collection::vec(gen_part(), 0..40),
    ) {
        let raw = gen_message(if mixed { "mixed" } else { "related" }, &parts);
        let Ok(parsed) = parse_message(&raw) else {
            return Ok(());
        };
        let mut ids: Vec<&str> = parsed.attachments.iter().map(|a| a.part_id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        prop_assert_eq!(ids.len(), parsed.attachments.len(), "a part is listed twice");
        for info in &parsed.attachments {
            let found = attachment_part(&raw, &info.part_id);
            prop_assert!(matches!(found, Ok(Some(_))), "{} can't be saved", info.part_id);
        }
    }

    /// #1377: every entry of `inline_parts` is what `inline_part` finds
    /// for that id, every Content-ID of the message has its one entry, and
    /// an id that isn't there finds nothing in either.
    #[test]
    fn inline_parts_equals_inline_part(
        mixed in any::<bool>(),
        parts in proptest::collection::vec(gen_part(), 0..40),
    ) {
        let raw = gen_message(if mixed { "mixed" } else { "related" }, &parts);
        let all = inline_parts(&raw);
        let parsed = parse_message(&raw);
        prop_assert_eq!(
            all.as_ref().map(|_| ()).map_err(Clone::clone),
            parsed.as_ref().map(|_| ()).map_err(Clone::clone)
        );
        let (Ok(all), Ok(parsed)) = (all, parsed) else {
            return Ok(());
        };
        let mut keys: Vec<&String> = all.iter().map(|(id, _)| id).collect();
        keys.sort();
        keys.dedup();
        prop_assert_eq!(keys.len(), all.len(), "an id is listed twice");
        // Filtering by type keeps exactly the matching entries, in order
        // (#1555 review).
        let images = inline_parts_where(&raw, |t| t.starts_with("image/"));
        let want: Vec<_> = all
            .iter()
            .filter(|(_, p)| p.mime_type.starts_with("image/"))
            .cloned()
            .collect();
        prop_assert_eq!(images, Ok(want));
        for id in parsed.attachments.iter().filter_map(|a| a.content_id.as_ref()) {
            prop_assert!(id.is_empty() || all.iter().any(|(k, _)| k == id), "{} is missing", id);
        }
        for (id, part) in &all {
            prop_assert_eq!(inline_part(&raw, id), Ok(Some(part.clone())));
        }
        for missing in ["c9", "nope@example.org", ""] {
            prop_assert!(all.iter().all(|(k, _)| k != missing));
            prop_assert_eq!(inline_part(&raw, missing), Ok(None));
        }
    }
}

/// #1377 review: a part over the per-part or the total cap is listed
/// without bytes and never decoded, and a small part after it still is.
#[test]
fn inline_parts_capped_leaves_out_what_does_not_fit_and_keeps_the_rest() {
    // Lines joined with CRLF in code, so no literal continuation can leave
    // indentation in a header or a boundary line.
    let mut lines: Vec<String> = [
        "Subject: x",
        "MIME-Version: 1.0",
        "Content-Type: multipart/related; boundary=\"b\"",
        "",
        "--b",
        "Content-Type: text/html",
        "",
        "<p>x</p>",
    ]
    .iter()
    .map(|l| (*l).to_owned())
    .collect();
    for (id, body) in [
        ("a", "a".repeat(10)),
        ("too-big", "t".repeat(100)),
        ("b", "b".repeat(10)),
        ("over-total", "o".repeat(30)),
        ("c", "cc".to_owned()),
    ] {
        lines.push("--b".to_owned());
        lines.push("Content-Type: image/png".to_owned());
        lines.push("Content-Disposition: inline".to_owned());
        lines.push(format!("Content-ID: <{id}>"));
        lines.push(String::new());
        lines.push(body);
    }
    lines.push("--b--".to_owned());
    lines.push(String::new());
    let raw = lines.join("\r\n");
    // Encoded sizes are within a line ending of the bodies: 10 + 10 fit
    // under 40, and 20 + 30 doesn't; 2 more still does.
    let parts = inline_parts_capped(raw.as_bytes(), |_| true, 50, 40).expect("parse");
    let got: Vec<(&str, Option<usize>)> = parts
        .iter()
        .map(|p| (p.content_id.as_str(), p.bytes.as_ref().map(Vec::len)))
        .collect();
    assert_eq!(
        got,
        vec![
            ("a", Some(10)),
            ("too-big", None),
            ("b", Some(10)),
            ("over-total", None),
            ("c", Some(2)),
        ]
    );
    // Uncapped, every part is decoded, as inline_parts_where does.
    let all = inline_parts_where(raw.as_bytes(), |_| true).expect("parse");
    assert_eq!(all.len(), 5);
    assert_eq!(all[1].1.bytes.len(), 100);
}
