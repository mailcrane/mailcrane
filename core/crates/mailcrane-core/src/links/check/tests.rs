use super::*;
use proptest::prelude::*;

fn warns(href: &str, text: Option<&str>) -> Vec<LinkWarning> {
    check_link(href, text).warnings
}

#[test]
fn matching_link_has_no_warning() {
    let c = check_link(
        "https://example.com/login",
        Some("https://example.com/login"),
    );
    assert!(c.warnings.is_empty());
    assert_eq!(c.display_host, "example.com");
    assert!(!c.is_http);
}

#[test]
fn text_host_mismatch_names_the_text_host() {
    let w = warns(
        "https://example.net/login",
        Some("https://example.com/login"),
    );
    assert_eq!(
        w,
        vec![LinkWarning::TextHostMismatch {
            text_host: "example.com".into()
        }]
    );
}

#[test]
fn mismatch_forms() {
    let mismatch = |text: &str| {
        warns("https://example.net/", Some(text))
            .iter()
            .any(|w| matches!(w, LinkWarning::TextHostMismatch { .. }))
    };
    assert!(mismatch("www.example.com"));
    assert!(mismatch("example.com"));
    assert!(mismatch("EXAMPLE.com/path"));
    // Same organisation, www and case are ignored.
    assert!(!mismatch("www.example.net"));
    assert!(!mismatch("Mail.Example.NET"));
    // Not a URL or domain.
    assert!(!mismatch("Click here"));
    assert!(!mismatch("report.pdf"));
    assert!(!mismatch("v1.2"));
    assert!(!mismatch(""));
}

#[test]
fn text_is_compared_in_punycode() {
    let c = check_link(
        "https://xn--e1afmkfd.example.org/",
        Some("пример.example.org"),
    );
    assert!(c.warnings.is_empty(), "{:?}", c.warnings);
}

#[test]
fn ip_literals() {
    assert!(warns("https://192.0.2.1/", None).contains(&LinkWarning::IpAddress));
    assert!(warns("https://[2001:db8::1]/", None).contains(&LinkWarning::IpAddress));
    assert!(!warns("https://example.com/", None).contains(&LinkWarning::IpAddress));
}

#[test]
fn user_info() {
    let c = check_link("https://example.com@example.net/", None);
    assert!(c.warnings.contains(&LinkWarning::UserInfo));
    assert_eq!(c.display_host, "example.net");
}

#[test]
fn http_is_flagged_not_secure() {
    let c = check_link("http://example.com/", None);
    assert!(c.is_http);
    assert_eq!(c.warnings, vec![LinkWarning::Http]);
}

#[test]
fn other_schemes_are_unsupported() {
    for href in [
        "javascript:alert(1)",
        "mailto:a@example.com",
        "ftp://example.com/",
        "nonsense",
    ] {
        assert_eq!(
            warns(href, None),
            vec![LinkWarning::UnsupportedScheme],
            "{href}"
        );
    }
}

#[test]
fn single_script_idn_shows_unicode() {
    let c = check_link("https://пример.рф/", None);
    assert!(c.warnings.is_empty());
    assert_eq!(c.display_host, "пример.рф");
    let c = check_link("https://例え.中国/", None);
    assert!(c.warnings.is_empty());
    assert_eq!(c.display_host, "例え.中国");
}

#[test]
fn mixed_script_shows_punycode() {
    // Latin "exampl" plus Cyrillic "е".
    let c = check_link("https://exampl\u{435}.com/", None);
    assert!(c.warnings.contains(&LinkWarning::MixedScript));
    assert!(c.display_host.starts_with("xn--"), "{}", c.display_host);
    assert_eq!(c.display_host, c.ascii_host);
}

#[test]
fn a_slash_look_alike_in_the_host_shows_in_punycode() {
    // #2582: U+2044 reads as "bank.example/login", but the host is a
    // subdomain of evil.example. The A-label is RFC 3492 Punycode of the
    // label as written (UTS #46 leaves U+2044 as it is).
    let c = check_link("https://bank.example\u{2044}login.evil.example/u", None);
    assert_eq!(c.ascii_host, "bank.xn--examplelogin-xk0g.evil.example");
    assert_eq!(c.display_host, c.ascii_host);
    assert!(
        c.warnings.contains(&LinkWarning::MixedScript),
        "{:?}",
        c.warnings
    );
    // The other slashes and a dot leader: whatever the host becomes, it is
    // never shown with the look-alike, and a slash is never shown at all.
    for look in ['\u{2215}', '\u{FF0F}', '\u{2024}'] {
        let c = check_link(
            &format!("https://bank.example{look}login.evil.example/u"),
            None,
        );
        assert!(
            !c.display_host.contains([look, '/']),
            "{look:?}: {}",
            c.display_host
        );
    }
}

#[test]
fn unknown_script_counts_as_mixed() {
    // Ethiopic is not in the table.
    let c = check_link("https://\u{1200}\u{1201}.example.com/", None);
    assert!(c.warnings.contains(&LinkWarning::MixedScript));
}

#[test]
fn too_long_skips_the_text_comparison() {
    let href = format!("https://example.net/{}", "a".repeat(3000));
    let c = check_link(&href, Some("example.com"));
    assert_eq!(c.warnings, vec![LinkWarning::TooLong]);
    assert_eq!(c.display_host, "example.net");
}

// Hostile input (regression tests for M5-07 part A).

fn has_mismatch(w: &[LinkWarning]) -> bool {
    w.iter()
        .any(|w| matches!(w, LinkWarning::TextHostMismatch { .. }))
}

#[test]
fn homograph_mixed_into_latin_labels_is_caught() {
    // Cyrillic а (U+0430), о (U+043E), р (U+0440) and Greek ο (U+03BF) in
    // otherwise Latin labels.
    for href in [
        "https://ex\u{0430}mple.com/",
        "https://examp\u{043E}le.org/",
        "https://\u{0440}aypal-example.net/",
        "https://ex\u{03BF}mple.com/",
        "https://login.ex\u{0430}mple.com/",
    ] {
        let c = check_link(href, None);
        assert!(c.warnings.contains(&LinkWarning::MixedScript), "{href}");
        assert!(
            c.display_host.contains("xn--"),
            "{href}: {}",
            c.display_host
        );
        assert!(c.display_host.is_ascii(), "{href}");
    }
}

#[test]
fn whole_script_lookalike_is_caught_by_the_text() {
    // An all-Cyrillic label that looks like "example": one script, so it is
    // shown in Unicode without MixedScript (rule A2), but text naming
    // example.com still differs from it once both are in punycode.
    let href = "https://\u{0435}\u{0445}\u{0430}\u{043C}\u{0440}\u{04CF}\u{0435}.com/";
    let c = check_link(href, Some("https://example.com/"));
    assert!(!c.warnings.contains(&LinkWarning::MixedScript));
    assert!(has_mismatch(&c.warnings), "{:?}", c.warnings);
}

#[test]
fn fullwidth_and_ideographic_dots_in_text_are_dots() {
    for text in [
        "example\u{FF0E}com",
        "example\u{3002}com",
        "www\u{FF61}example\u{FF0E}com",
    ] {
        assert!(
            has_mismatch(&warns("https://example.net/", Some(text))),
            "{text}"
        );
        assert!(
            !has_mismatch(&warns("https://example.com/", Some(text))),
            "{text}"
        );
    }
}

/// #2689 self-review: the middle dots and the digits with a full stop
/// hide a host in link text as they do in a sender name.
#[test]
fn middle_dots_and_digit_full_stops_in_text_are_dots() {
    for (text, host) in [
        ("paypal\u{2219}com", "https://paypal.com/"),
        ("paypal\u{00B7}com", "https://paypal.com/"),
        ("office36\u{248C}com", "https://office365.com/"),
        ("yourbank\u{06F0}example", "https://yourbank.example/"),
    ] {
        assert!(
            has_mismatch(&warns("https://example.net/", Some(text))),
            "{text}"
        );
        assert!(!has_mismatch(&warns(host, Some(text))), "{text}");
    }
}

/// #2700 review: text naming the link's own Catalan host, as written, is
/// no mismatch; the same text on another site's link is.
#[test]
fn an_own_idn_host_in_the_text_is_no_mismatch() {
    assert!(!has_mismatch(&warns(
        "https://col\u{00B7}legi.cat/",
        Some("col\u{00B7}legi.cat")
    )));
    assert!(has_mismatch(&warns(
        "https://example.net/",
        Some("col\u{00B7}legi.cat")
    )));
}

#[test]
fn user_info_tricks() {
    for (href, host) in [
        ("https://example.com@example.net/", "example.net"),
        ("https://example.com:443@example.net/", "example.net"),
        ("https://user:pass@example.net/", "example.net"),
        (
            "https://www.example.com%2Flogin@example.net/",
            "example.net",
        ),
        ("HTTPS://EXAMPLE.COM@EXAMPLE.NET/", "example.net"),
        ("https://example.com@192.0.2.1/", "192.0.2.1"),
    ] {
        let c = check_link(href, None);
        assert!(c.warnings.contains(&LinkWarning::UserInfo), "{href}");
        assert_eq!(c.display_host, host, "{href}");
    }
    // Text naming the fake host before the @ is a mismatch too.
    let w = warns(
        "https://example.com@example.net/",
        Some("https://example.com/"),
    );
    assert!(w.contains(&LinkWarning::UserInfo));
    assert!(has_mismatch(&w));
    // A backslash is a path separator in http(s): the host really is
    // example.com, so there is no user info to warn about.
    let c = check_link("https://example.com\\@example.net/", None);
    assert_eq!(c.display_host, "example.com");
    assert!(!c.warnings.contains(&LinkWarning::UserInfo));
}

#[test]
fn script_and_data_urls_are_never_web_links() {
    for href in [
        "javascript:alert(1)",
        "JaVaScRiPt:alert(1)",
        " javascript:alert(1)",
        "\tjava\nscript:alert(1)",
        "javascript://example.com/%0Aalert(1)",
        "data:text/html,<script>alert(1)</script>",
        "data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==",
        "vbscript:msgbox(1)",
        "file:///etc/passwd",
        "blob:https://example.com/0000",
        "intent://example.com#Intent;scheme=https;end",
        "",
        "   ",
        "//example.com/",
        "/relative/path",
    ] {
        let c = check_link(href, Some("https://example.com/"));
        assert_eq!(c.warnings, vec![LinkWarning::UnsupportedScheme], "{href:?}");
        assert!(c.display_host.is_empty(), "{href:?}");
    }
}

#[test]
fn length_limit_boundaries() {
    let base = "https://example.net/";
    let at_limit = format!("{base}{}", "a".repeat(MAX_LINK_BYTES - base.len()));
    assert_eq!(at_limit.len(), MAX_LINK_BYTES);
    assert!(!warns(&at_limit, None).contains(&LinkWarning::TooLong));
    let over = format!("{at_limit}a");
    assert!(warns(&over, None).contains(&LinkWarning::TooLong));
    // A huge link and huge text: no panic, and the host still comes back.
    let huge = format!("{base}?q={}", "%41".repeat(400_000));
    let c = check_link(&huge, Some(&"example.com".repeat(100_000)));
    assert_eq!(c.warnings, vec![LinkWarning::TooLong]);
    assert_eq!(c.display_host, "example.net");
    // A huge host is not a valid DNS name; still no panic.
    let _ = check_link(&format!("https://{}.example/", "a".repeat(100_000)), None);
}

#[test]
fn mismatched_text_variants() {
    let href = "https://example.net/login";
    for text in [
        "HTTPS://EXAMPLE.COM/login",
        "http://example.com",
        "https://www.example.com/login?next=/",
        "example.com/login",
        "www.example.com",
        "https://example.com:8443/",
        "https://192.0.2.1/",
        "https://example.co.uk/",
        "\u{00A0}example.com\u{00A0}",
        // Every host-like word counts since #976, not only text that is one whole.
        "example.com is our partner",
        "Click https://example.com now",
        "(example.com)",
        "pay\u{200B}example.com",
        // Unassigned default-ignorables draw as nothing too (#1498).
        "exa\u{E0080}mple.com",
        "exa\u{FFF0}mple.com",
        "exa\u{E0FFF}mple.com",
    ] {
        assert!(has_mismatch(&warns(href, Some(text))), "{text:?}");
    }
    for text in [
        "https://example.net/",
        "https://login.example.net/other",
        "WWW.EXAMPLE.NET",
        "Log in to your account",
        "Visit example.net or login.example.net",
        "Write to help@example.com",
        "invoice.pdf",
        "1.2.3",
        "...",
        "example.",
        ".com",
        "https://",
        "\u{200B}",
    ] {
        assert!(!has_mismatch(&warns(href, Some(text))), "{text:?}");
    }
    // Two-label public suffixes: different organisations under co.uk.
    assert!(has_mismatch(&warns(
        "https://example.co.uk/",
        Some("other-example.co.uk")
    )));
    assert!(!has_mismatch(&warns(
        "https://mail.example.co.uk/",
        Some("www.example.co.uk")
    )));
}

#[test]
fn ip_address_forms() {
    for href in [
        "https://192.0.2.1/",
        "https://3221225985/",
        "https://0xC0.0.2.1/",
        "https://0300.0.2.1/",
        "https://[::ffff:192.0.2.1]/",
        "https://[2001:db8::1]:8443/",
    ] {
        assert!(
            warns(href, None).contains(&LinkWarning::IpAddress),
            "{href}"
        );
    }
}

#[test]
fn link_text_lookup_uses_canonical_urls() {
    let links = [
        ("https://EXAMPLE.org/a", "first"),
        ("https://пример.рф/", "idn"),
        ("not a url", "junk"),
    ];
    assert_eq!(link_text_for("https://example.org/a", links), Some("first"));
    assert_eq!(
        link_text_for("https://xn--e1afmkfd.xn--p1ai/", links),
        Some("idn")
    );
    assert_eq!(link_text_for("https://example.org/b", links), None);
    assert_eq!(link_text_for(&"a".repeat(5000), links), None);
}

// #2266: an href isn't unique; any copy whose text names another site wins.

/// The text-host mismatch `check_link` gives `url` with the text found for it.
fn mismatch_for<'a>(url: &str, links: &[(&'a str, &'a str)]) -> Option<String> {
    let text = link_text_for(url, links.iter().copied());
    check_link(url, text)
        .warnings
        .into_iter()
        .find_map(|w| match w {
            LinkWarning::TextHostMismatch { text_host } => Some(text_host),
            _ => None,
        })
}

const X: &str = "https://example.net/x";
const LIE: &str = "https://example.com/login";

#[test]
fn a_second_link_to_the_same_href_with_spoofed_text_is_found() {
    let honest_first = [(X, "https://example.net/x"), (X, LIE)];
    assert_eq!(link_text_for(X, honest_first), Some(LIE));
    assert_eq!(
        mismatch_for(X, &honest_first).as_deref(),
        Some("example.com")
    );
    let spoofed_first = [(X, LIE), (X, "https://example.net/x")];
    assert_eq!(link_text_for(X, spoofed_first), Some(LIE));
    let middle = [(X, "Read more"), (X, LIE), (X, "https://example.net/x")];
    assert_eq!(link_text_for(X, middle), Some(LIE));
}

#[test]
fn an_empty_first_copy_does_not_hide_the_text() {
    let links = [(X, ""), (X, LIE)];
    assert_eq!(link_text_for(X, links), Some(LIE));
    assert_eq!(mismatch_for(X, &links).as_deref(), Some("example.com"));
    // Only empty copies: the empty text, not `None`.
    assert_eq!(link_text_for(X, [(X, ""), (X, "")]), Some(""));
    // Empty first, honest second: the honest text.
    assert_eq!(
        link_text_for(X, [(X, ""), (X, "Read more")]),
        Some("Read more")
    );
}

#[test]
fn honest_duplicates_return_the_first_text() {
    let links = [
        (X, "https://example.net/x"),
        ("https://example.org/", LIE),
        (X, "https://example.net/x"),
    ];
    assert_eq!(link_text_for(X, links), Some("https://example.net/x"));
    assert_eq!(mismatch_for(X, &links), None);
    assert_eq!(link_text_for(X, [(X, "one"), (X, "two")]), Some("one"));
}

#[test]
fn a_url_text_beats_a_plain_text_for_the_same_href() {
    // Neither warns, so the first non-empty text: what was returned before.
    let links = [(X, "https://example.net/x"), (X, "Read more")];
    assert_eq!(link_text_for(X, links), Some("https://example.net/x"));
    assert_eq!(mismatch_for(X, &links), None);
    // A plain text first: no warning either way, so nothing visible changes.
    let links = [(X, "Read more"), (X, "https://example.net/x")];
    assert_eq!(mismatch_for(X, &links), None);
}

#[test]
fn the_same_href_written_differently_is_one_group() {
    let links = [
        ("HTTPS://Example.NET/x", "https://example.net/x"),
        ("https://example.net/x", LIE),
    ];
    assert_eq!(link_text_for(X, links), Some(LIE));
    let idn = [
        ("https://пример.рф/", "https://пример.рф/"),
        ("https://xn--e1afmkfd.xn--p1ai/", LIE),
    ];
    assert_eq!(
        mismatch_for("https://xn--e1afmkfd.xn--p1ai/", &idn).as_deref(),
        Some("example.com")
    );
}

#[test]
fn two_lies_either_warns() {
    let links = [
        (X, "https://example.com/login"),
        (X, "https://example.org/login"),
    ];
    assert!(mismatch_for(X, &links).is_some());
}

#[test]
fn a_split_text_is_probed_whole() {
    // Nothing visible, then the full text: the probe sees both parts, as
    // `check_link` does.
    let split = format!("{LINK_TEXT_PARTS}{LIE}");
    let links = [(X, "https://example.net/x"), (X, split.as_str())];
    assert_eq!(link_text_for(X, links), Some(split.as_str()));
    assert_eq!(mismatch_for(X, &links).as_deref(), Some("example.com"));
}

#[test]
fn one_liar_among_many_is_found() {
    for at in [0, 1, 250, 498, 499] {
        let mut links = vec![(X, "https://example.net/x"); 500];
        if let Some(slot) = links.get_mut(at) {
            *slot = (X, LIE);
        }
        assert_eq!(link_text_for(X, links.iter().copied()), Some(LIE), "{at}");
    }
}

#[test]
fn a_long_href_still_matches_nothing() {
    let long = format!("https://example.net/{}", "a".repeat(3000));
    assert_eq!(
        link_text_for(&long, [(long.as_str(), LIE), (long.as_str(), "")]),
        None
    );
    assert_eq!(link_text_for(X, [(long.as_str(), LIE), (X, "")]), Some(""));
}

/// #2266 criterion 4: the app finds the text with the tapped URL and checks
/// the cleaned one. Cleaning keeps the host, so the mismatch is the same.
#[test]
fn the_cleaned_link_gives_the_same_mismatch() {
    let tapped = "https://example.net/x?utm_source=mail&id=1";
    let target = crate::links::clean_url(tapped);
    assert_ne!(target, tapped);
    let links = [(tapped, "https://example.net/x"), (tapped, LIE)];
    let text = link_text_for(tapped, links);
    assert_eq!(text, Some(LIE));
    assert_eq!(
        warns(&target, text),
        vec![LinkWarning::TextHostMismatch {
            text_host: "example.com".into()
        }]
    );
}

/// #2265 and #2266 together, end to end: an honest link, then one to the
/// same href around a table whose text after the table names another site.
/// Without #2265 that text is lost; without #2266 the honest copy hides it.
#[test]
fn a_spoofed_outer_link_around_a_table_warns() {
    let html = "<a href=\"https://example.net/x\">https://example.net/x</a>\
                <a href=\"https://example.net/x\"><table><tr><td>\
                <a href=\"https://example.net/x\"></a></td></tr></table>\
                https://example.com/login</a>";
    let raw = format!("Subject: t\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n");
    let parsed = mailcrane_mime::parse_message(raw.as_bytes())
        .ok()
        .and_then(|m| m.text_html);
    assert!(parsed.is_some());
    let Some(body) = parsed else { return };
    let out = mailcrane_mime::sanitize_html(
        &body,
        &mailcrane_mime::SanitizeOptions {
            allow_remote_content: false,
            cid_url: |id| format!("mailcrane-cid://m/{id}"),
        },
    );
    let links: Vec<(&str, &str)> = out
        .links
        .iter()
        .map(|l| (l.href.as_str(), l.text.as_str()))
        .collect();
    assert_eq!(
        mismatch_for(X, &links).as_deref(),
        Some("example.com"),
        "{links:?}"
    );
}

#[test]
fn whole_script_latin_lookalikes_show_in_punycode() {
    // All-Cyrillic or all-Greek labels made only of letters that look Latin,
    // under a Latin top-level domain (review of #267).
    for href in [
        // аррӏе.com
        "https://\u{0430}\u{0440}\u{0440}\u{04CF}\u{0435}.com/",
        // сосо.com
        "https://\u{0441}\u{043E}\u{0441}\u{043E}.com/",
        // ехаmрӏе is not all lookalikes (м); ехарӏе is.
        "https://\u{0435}\u{0445}\u{0430}\u{0440}\u{04CF}\u{0435}.net/",
        // In a subdomain, with digits and a hyphen.
        "https://login.\u{0430}\u{0440}\u{0440}\u{04CF}\u{0435}-2.example.com/",
        // Greek οκ.org
        "https://\u{03BF}\u{03BA}.org/",
        // Uppercase Cyrillic is lowercased by IDNA first.
        "https://\u{0410}\u{0420}\u{0420}\u{04C0}\u{0415}.com/",
    ] {
        let c = check_link(href, None);
        assert!(
            c.warnings.contains(&LinkWarning::LookalikeHost),
            "{href}: {:?}",
            c.warnings
        );
        assert!(!c.warnings.contains(&LinkWarning::MixedScript), "{href}");
        assert!(
            c.display_host.contains("xn--"),
            "{href}: {}",
            c.display_host
        );
        assert!(c.display_host.is_ascii(), "{href}");
        assert_eq!(c.display_host, c.ascii_host, "{href}");
    }
}

#[test]
fn real_words_in_their_own_script_stay_in_unicode() {
    for (href, shown) in [
        ("https://пример.рф/", "пример.рф"),
        ("https://例え.jp/", "例え.jp"),
        ("https://例え.中国/", "例え.中国"),
        // A Cyrillic word with letters that don't imitate Latin, even under .com.
        ("https://пример.com/", "пример.com"),
        // A lookalike label under its own script's domain is left alone.
        (
            "https://\u{0430}\u{0440}\u{0440}\u{04CF}\u{0435}.рф/",
            "\u{0430}\u{0440}\u{0440}\u{04CF}\u{0435}.рф",
        ),
        // Greek word with a non-lookalike letter (λ).
        ("https://\u{03BB}\u{03BF}.org/", "\u{03BB}\u{03BF}.org"),
    ] {
        let c = check_link(href, None);
        assert!(c.warnings.is_empty(), "{href}: {:?}", c.warnings);
        assert_eq!(c.display_host, shown, "{href}");
    }
}

#[test]
fn lookalike_and_text_warnings_both_show() {
    // The dialog names both the lookalike host and the text it imitates.
    let w = warns(
        "https://\u{0430}\u{0440}\u{0440}\u{04CF}\u{0435}.com/",
        Some("apple.com"),
    );
    assert!(w.contains(&LinkWarning::LookalikeHost));
    assert!(has_mismatch(&w));
    // With text that isn't a host, the lookalike warning stands alone.
    let w = warns(
        "https://\u{0430}\u{0440}\u{0440}\u{04CF}\u{0435}.com/",
        Some("Sign in"),
    );
    assert_eq!(w, vec![LinkWarning::LookalikeHost]);
}

#[test]
fn the_fixture_lookalike_link_warns() {
    // tests/fixtures/html/link-mismatch.html: an all-Cyrillic lookalike
    // under the reserved .example TLD, so it can never reach a real site.
    let c = check_link(
        "https://\u{0430}\u{0440}\u{0440}\u{04CF}\u{0435}.example/",
        Some("Sign in to your account"),
    );
    assert_eq!(c.warnings, vec![LinkWarning::LookalikeHost]);
    assert!(c.display_host.starts_with("xn--"), "{}", c.display_host);
}

#[test]
fn imitates_latin_edge_cases() {
    assert!(!imitates_latin(""));
    assert!(!imitates_latin("com"));
    assert!(!imitates_latin("example.com"));
    assert!(!imitates_latin("..."));
    assert!(imitates_latin("\u{0430}.com."));
    assert!(!imitates_latin("\u{0430}"));
}

proptest! {
    #[test]
    fn never_panics(href in "\\PC{0,300}", text in proptest::option::of("\\PC{0,300}")) {
        let _ = check_link(&href, text.as_deref());
    }

    #[test]
    fn url_shaped_input_never_panics(
        host in "[a-z\u{0400}-\u{04FF}\u{FF0E}.@:\\[\\]0-9-]{0,60}",
        path in "\\PC{0,60}",
        text in proptest::option::of("[a-z\u{0400}-\u{04FF}\u{3002}.:/@0-9-]{0,60}"),
    ) {
        let href = format!("https://{host}/{path}");
        let c = check_link(&href, text.as_deref());
        // A host that has an ASCII form is never shown as empty.
        prop_assert!(c.ascii_host.is_empty() || !c.display_host.is_empty());
        let _ = link_text_for(&href, [(href.as_str(), "t")]);
    }

    /// #2266: whatever the order, if any copy of the tapped href has text
    /// that names another site, the text found for it warns.
    #[test]
    fn any_mismatch_wins(
        links in proptest::collection::vec(
            (
                prop_oneof![
                    Just("https://example.net/x"),
                    Just("HTTPS://EXAMPLE.net/x"),
                    Just("https://example.org/y"),
                ],
                prop_oneof![
                    Just(""),
                    Just("Read more"),
                    Just("https://example.net/x"),
                    Just("https://example.com/login"),
                    Just("example.org"),
                    Just("\u{2063}https://example.com/"),
                ],
            ),
            0..24,
        ),
        tapped in prop_oneof![Just("https://example.net/x"), Just("https://example.org/y")],
    ) {
        let wanted = canonical_href(tapped);
        let any_lie = links.iter().any(|(href, text)| {
            canonical_href(href) == wanted
                && check_link(tapped, Some(text))
                    .warnings
                    .iter()
                    .any(|w| matches!(w, LinkWarning::TextHostMismatch { .. }))
        });
        let found = link_text_for(tapped, links.iter().copied());
        let warned = check_link(tapped, found)
            .warnings
            .iter()
            .any(|w| matches!(w, LinkWarning::TextHostMismatch { .. }));
        prop_assert_eq!(warned, any_lie);
    }
}

/// #1167: link text naming one registrant under `com.zz` over an href to
/// another is a mismatch.
#[test]
fn another_registrant_under_com_pl_is_a_mismatch() {
    assert_eq!(
        warns(
            "https://example2.com.zz/login",
            Some("https://example.com.zz/login")
        ),
        vec![LinkWarning::TextHostMismatch {
            text_host: "example.com.zz".into()
        }]
    );
    assert!(warns(
        "https://login.example.com.zz/x",
        Some("https://www.example.com.zz/x")
    )
    .is_empty());
}

/// #1191: link text naming one tenant of a shared hosting suffix over a link
/// to another tenant warns; the tenant's own subdomain doesn't.
#[test]
fn another_tenant_of_a_hosting_suffix_is_another_site() {
    assert_eq!(
        warns("https://mallory.pages.dev/login", Some("alice.pages.dev")),
        vec![LinkWarning::TextHostMismatch {
            text_host: "alice.pages.dev".into()
        }]
    );
    assert!(warns("https://login.alice.pages.dev/", Some("alice.pages.dev")).is_empty());
}

/// #1263: the same for any private suffix of the Public Suffix List.
#[test]
fn another_tenant_of_github_io_is_another_site() {
    assert_eq!(
        warns("https://mallory.github.io/", Some("alice.github.io")),
        vec![LinkWarning::TextHostMismatch {
            text_host: "alice.github.io".into()
        }]
    );
    assert!(warns("https://www.alice.github.io/", Some("alice.github.io")).is_empty());
    assert_eq!(
        warns("https://b.synology.me/", Some("a.synology.me")),
        vec![LinkWarning::TextHostMismatch {
            text_host: "a.synology.me".into()
        }]
    );
}

/// #1257: the same for a dynamic-DNS suffix.
#[test]
fn another_tenant_of_a_dynamic_dns_suffix_is_another_site() {
    assert_eq!(
        warns("https://mallory.duckdns.org/", Some("alice.duckdns.org")),
        vec![LinkWarning::TextHostMismatch {
            text_host: "alice.duckdns.org".into()
        }]
    );
    assert!(warns("https://www.alice.duckdns.org/", Some("alice.duckdns.org")).is_empty());
    // Under a TLD we don't list too (#1259 review).
    assert_eq!(
        warns("https://mallory.hopto.me/", Some("alice.hopto.me")),
        vec![LinkWarning::TextHostMismatch {
            text_host: "alice.hopto.me".into()
        }]
    );
    assert!(warns("https://www.alice.ngrok.io/", Some("alice.ngrok.io")).is_empty());
    // Known false positive (auth::org_domain's doc): the service's own bare
    // domain is a suffix, so its hosts are apart.
    assert_eq!(
        warns("https://www.duckdns.org/", Some("duckdns.org")),
        vec![LinkWarning::TextHostMismatch {
            text_host: "duckdns.org".into()
        }]
    );
}

// #2270: a limit on what the link list holds must not read as "nothing to
// warn about".

const SPOOF_HREF: &str = "https://example.net/login";
const SPOOF_TEXT: &str = "https://example.com/login";

/// The `(href, text)` pairs `sanitize_html` collects from `html`.
fn collected(html: &str) -> Vec<(String, String)> {
    let raw = format!("Subject: t\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n");
    let parsed = mailcrane_mime::parse_message(raw.as_bytes())
        .ok()
        .and_then(|m| m.text_html);
    assert!(parsed.is_some());
    let Some(body) = parsed else {
        return Vec::new();
    };
    mailcrane_mime::sanitize_html(
        &body,
        &mailcrane_mime::SanitizeOptions {
            allow_remote_content: false,
            cid_url: |id| format!("mailcrane-cid://m/{id}"),
        },
    )
    .links
    .into_iter()
    .map(|l| (l.href, l.text))
    .collect()
}

fn pairs(links: &[(String, String)]) -> Vec<(&str, &str)> {
    links
        .iter()
        .map(|(h, t)| (h.as_str(), t.as_str()))
        .collect()
}

/// `n` harmless links, each to its own page, then the spoof.
fn decoys_then_spoof(n: usize) -> String {
    let mut html: String = (0..n)
        .map(|i| format!("<a href=\"https://example.org/{i}\">Item {i}</a> "))
        .collect();
    html.push_str(&format!("<a href=\"{SPOOF_HREF}\">{SPOOF_TEXT}</a>"));
    html
}

fn not_checked(check: &LinkCheck) -> bool {
    check.warnings.contains(&LinkWarning::TextNotChecked)
}

fn mismatched(check: &LinkCheck) -> bool {
    check
        .warnings
        .iter()
        .any(|w| matches!(w, LinkWarning::TextHostMismatch { .. }))
}

#[test]
fn a_spoof_past_the_link_cap_is_not_checked() {
    let links = collected(&decoys_then_spoof(mailcrane_mime::MAX_LINKS));
    let links = pairs(&links);
    // The cap: the spoof is nowhere in the list.
    assert_eq!(links.len(), mailcrane_mime::MAX_LINKS);
    assert!(links.iter().all(|(href, _)| *href != SPOOF_HREF));
    // Before #2270 the app checked it like this, and nothing warned.
    assert!(
        check_link(SPOOF_HREF, link_text_for(SPOOF_HREF, links.iter().copied()))
            .warnings
            .is_empty()
    );
    let check = check_tapped_link(SPOOF_HREF, SPOOF_HREF, &links);
    assert!(not_checked(&check), "{:?}", check.warnings);
    assert_eq!(check.display_host, "example.net");
}

#[test]
fn a_spoof_past_the_cap_sharing_an_honest_href_is_not_checked() {
    // 499 decoys and an honest copy of X fill the list; the spoofed copy of
    // X comes 501st and is cut. The lookup finds the honest one.
    let mut html: String = (0..mailcrane_mime::MAX_LINKS - 1)
        .map(|i| format!("<a href=\"https://example.org/{i}\">Item {i}</a> "))
        .collect();
    html.push_str(&format!(
        "<a href=\"{X}\">{X}</a> <a href=\"{X}\">{SPOOF_TEXT}</a>"
    ));
    let links = collected(&html);
    let links = pairs(&links);
    assert_eq!(links.len(), mailcrane_mime::MAX_LINKS);
    assert_eq!(link_text_for(X, links.iter().copied()), Some(X));
    assert!(check_link(X, link_text_for(X, links.iter().copied()))
        .warnings
        .is_empty());
    let check = check_tapped_link(X, X, &links);
    assert_eq!(check.warnings, vec![LinkWarning::TextNotChecked]);
}

#[test]
fn a_list_under_the_cap_is_checked_as_before() {
    let links = collected(&decoys_then_spoof(mailcrane_mime::MAX_LINKS - 2));
    let links = pairs(&links);
    assert_eq!(links.len(), mailcrane_mime::MAX_LINKS - 1);
    let check = check_tapped_link(SPOOF_HREF, SPOOF_HREF, &links);
    assert_eq!(
        check.warnings,
        vec![LinkWarning::TextHostMismatch {
            text_host: "example.com".into()
        }]
    );
    let honest = check_tapped_link("https://example.org/3", "https://example.org/3", &links);
    assert!(honest.warnings.is_empty(), "{:?}", honest.warnings);
}

#[test]
fn a_full_list_warns_on_every_web_link_even_when_nothing_was_cut() {
    // Exactly 500: nothing was cut, but a full list can't say so.
    let links = collected(&decoys_then_spoof(mailcrane_mime::MAX_LINKS - 1));
    let links = pairs(&links);
    assert_eq!(links.len(), mailcrane_mime::MAX_LINKS);
    let spoof = check_tapped_link(SPOOF_HREF, SPOOF_HREF, &links);
    assert!(
        mismatched(&spoof) && not_checked(&spoof),
        "{:?}",
        spoof.warnings
    );
    let honest = check_tapped_link("https://example.org/3", "https://example.org/3", &links);
    assert_eq!(honest.warnings, vec![LinkWarning::TextNotChecked]);
    // A link that isn't in the list at all, and one with empty text.
    let mut empty: Vec<(&str, &str)> = vec![("https://example.org/e", ""); 499];
    empty.push((X, "Read more"));
    for tapped in ["https://example.org/e", "https://example.org/missing", X] {
        let check = check_tapped_link(tapped, tapped, &empty);
        assert_eq!(
            check.warnings,
            vec![LinkWarning::TextNotChecked],
            "{tapped}"
        );
    }
    // Other warnings come first, as before.
    let http = check_tapped_link("http://example.org/e", "http://example.org/e", &empty);
    assert_eq!(
        http.warnings,
        vec![LinkWarning::Http, LinkWarning::TextNotChecked]
    );
}

#[test]
fn ten_thousand_links_still_fill_only_the_list() {
    let links = collected(&decoys_then_spoof(10_000));
    let links = pairs(&links);
    assert_eq!(links.len(), mailcrane_mime::MAX_LINKS);
    let started = std::time::Instant::now();
    let check = check_tapped_link(SPOOF_HREF, SPOOF_HREF, &links);
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert!(not_checked(&check));
}

#[test]
fn a_tap_on_another_scheme_is_unchanged_by_a_full_list() {
    let links = vec![("https://example.org/e", "e"); mailcrane_mime::MAX_LINKS];
    for tapped in ["mailto:a@example.org", "javascript:alert(1)", "not a url"] {
        assert_eq!(
            check_tapped_link(tapped, tapped, &links),
            check_link(tapped, None),
            "{tapped}"
        );
    }
}

#[test]
fn without_links_the_tap_is_checked_as_before() {
    for tapped in [
        X,
        "http://192.0.2.1/",
        "https://user@example.net/",
        "mailto:a@example.org",
    ] {
        assert_eq!(
            check_tapped_link(tapped, tapped, &[]),
            check_link(tapped, None)
        );
    }
}

#[test]
fn the_cleaned_target_is_checked_and_the_tap_is_looked_up() {
    let links = [("https://example.net/x?utm_source=n", SPOOF_TEXT)];
    let check = check_tapped_link(
        "https://example.net/x?utm_source=n",
        "https://example.net/x",
        &links,
    );
    assert_eq!(
        check.warnings,
        vec![LinkWarning::TextHostMismatch {
            text_host: "example.com".into()
        }]
    );
}

// Sibling of the cap (#2270): link text is kept to `MAX_LINK_TEXT_CHARS`
// per part, and only `MAX_LINK_TEXT_CHARS * 8` bytes of it are read. A
// site named past either was never compared.

/// A link to X whose text names another site after `filler` characters.
fn spoof_after(filler: usize) -> Vec<(String, String)> {
    let words = "word ".repeat(filler / 5);
    collected(&format!("<a href=\"{X}\">{words} {SPOOF_TEXT}</a>"))
}

#[test]
fn a_site_named_after_the_text_cut_is_not_checked() {
    for filler in [200, 2_000] {
        let links = spoof_after(filler);
        let links = pairs(&links);
        assert_eq!(links.len(), 1);
        // The site was cut off, so before #2270 nothing warned.
        assert!(
            check_link(X, link_text_for(X, links.iter().copied()))
                .warnings
                .is_empty(),
            "{filler}"
        );
        let check = check_tapped_link(X, X, &links);
        assert_eq!(
            check.warnings,
            vec![LinkWarning::TextNotChecked],
            "{filler}"
        );
    }
    // Past the read budget in small pieces: the site is never read at all.
    let words = "<b>word</b> ".repeat(400);
    let links = collected(&format!("<a href=\"{X}\">{words} {SPOOF_TEXT}</a>"));
    let links = pairs(&links);
    assert!(check_link(X, link_text_for(X, links.iter().copied()))
        .warnings
        .is_empty());
    assert_eq!(
        check_tapped_link(X, X, &links).warnings,
        vec![LinkWarning::TextNotChecked]
    );
}

#[test]
fn a_cut_copy_of_the_href_is_not_hidden_by_an_honest_one() {
    let mut links = spoof_after(400);
    links.insert(0, (X.to_owned(), X.to_owned()));
    let links = pairs(&links);
    assert_eq!(link_text_for(X, links.iter().copied()), Some(X));
    let check = check_tapped_link(X, X, &links);
    assert_eq!(check.warnings, vec![LinkWarning::TextNotChecked]);
}

#[test]
fn a_site_drawn_after_override_filler_past_the_read_limit_is_not_checked() {
    // #2270 review: override pairs fill the read limit of the drawn text
    // and vanish from it, so the drawn part ends up short and empty, and
    // the reversed site that follows is never read into it.
    let pairs_filler = "\u{202E}\u{202C}".repeat(540);
    let html = format!(
        "<a href=\"{SPOOF_HREF}\"><span hidden>{pairs_filler}</span><b></b>\u{202E}nigol/moc.elpmaxe//:sptth</a>"
    );
    let links = collected(&html);
    let links = pairs(&links);
    assert_eq!(links.len(), 1);
    let text = links.first().map(|(_, t)| *t).unwrap_or_default();
    assert!(text.ends_with(mailcrane_mime::LINK_TEXT_CUT), "{text:?}");
    assert!(
        check_link(SPOOF_HREF, link_text_for(SPOOF_HREF, links.iter().copied()))
            .warnings
            .is_empty()
    );
    let check = check_tapped_link(SPOOF_HREF, SPOOF_HREF, &links);
    assert_eq!(check.warnings, vec![LinkWarning::TextNotChecked]);
}

#[test]
fn a_tapped_url_too_long_to_look_up_is_not_checked() {
    // Cleaning drops the long tracking query, so the target itself is short.
    let tapped = format!("{SPOOF_HREF}?utm_source={}", "a".repeat(3000));
    let links = [(tapped.as_str(), SPOOF_TEXT)];
    let check = check_tapped_link(&tapped, SPOOF_HREF, &links);
    assert_eq!(check.warnings, vec![LinkWarning::TextNotChecked]);
    // Without links (not HTML) nothing changes.
    assert!(check_tapped_link(&tapped, SPOOF_HREF, &[])
        .warnings
        .is_empty());
}

/// #2283 review: a stored href over 2,048 bytes isn't parsed, but the web
/// view resolves its `./` segments and reports a short URL. The tap can't
/// be matched to its text, so it warns.
#[test]
fn a_stored_href_too_long_to_parse_is_not_checked() {
    let long = format!("https://example.net/{}login", "./".repeat(1100));
    assert!(long.len() > 2048);
    let links = [(long.as_str(), SPOOF_TEXT)];
    // The old path finds no text and gives no warning.
    assert!(
        check_link(SPOOF_HREF, link_text_for(SPOOF_HREF, links.iter().copied()))
            .warnings
            .is_empty()
    );
    let check = check_tapped_link(SPOOF_HREF, SPOOF_HREF, &links);
    assert_eq!(check.warnings, vec![LinkWarning::TextNotChecked]);
    // A long stored href next to an honest short one still warns on any tap.
    let links = [(long.as_str(), SPOOF_TEXT), (X, "")];
    assert_eq!(
        check_tapped_link(X, X, &links).warnings,
        vec![LinkWarning::TextNotChecked]
    );
    // Another scheme is unchanged.
    let mail = "mailto:a@example.net";
    assert!(!check_tapped_link(mail, mail, &links)
        .warnings
        .contains(&LinkWarning::TextNotChecked));
}

#[test]
fn text_shorter_than_the_cut_is_checked_as_before() {
    // 180 characters and the site: the whole text fits, and is compared.
    let short = format!("{}{SPOOF_TEXT}", "word ".repeat(30));
    let links = [(X, short.as_str())];
    assert!(short.chars().count() < mailcrane_mime::MAX_LINK_TEXT_CHARS);
    let check = check_tapped_link(X, X, &links);
    assert_eq!(
        check.warnings,
        vec![LinkWarning::TextHostMismatch {
            text_host: "example.com".into()
        }]
    );
    let words = "word ".repeat(30);
    let honest = [(X, words.trim_end())];
    assert!(check_tapped_link(X, X, &honest).warnings.is_empty());
    // Exactly at the limit but not cut: no marker, no warning.
    let at_limit = collected(&format!("<a href=\"{X}\">{}</a>", "w".repeat(200)));
    assert!(check_tapped_link(X, X, &pairs(&at_limit))
        .warnings
        .is_empty());
}

/// #2728 review: link text that names a site in quotes, guillemets or
/// brackets, as a sender name may (#2678), is read as that site, so a link
/// to another one warns; the same text linking to that site doesn't.
#[test]
fn a_wrapped_site_in_link_text_is_compared() {
    for text in [
        "\u{201C}yourbank.example\u{201D}",
        "\u{00AB}yourbank.example\u{00BB}",
        "\"yourbank.example\"",
        "'yourbank.example'",
        "(yourbank.example)",
        "\u{FF08}yourbank.example\u{FF09}",
        "\u{300C}yourbank.example\u{300D}",
        "yourbank.example\u{2122}",
    ] {
        assert!(
            has_mismatch(&warns("https://attacker.example/", Some(text))),
            "{text:?}"
        );
        assert!(
            !has_mismatch(&warns("https://yourbank.example/", Some(text))),
            "{text:?}"
        );
    }
}
