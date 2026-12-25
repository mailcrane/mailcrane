//! Sanitiser tests: the XSS fixture suite, remote content, `cid:` images,
//! tracking pixels, and property tests.

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_mime::{
    sanitize_html, SanitizeOptions, SanitizedHtml, TrackerHit, TrackerKind, UnsanitisedHtml,
};

type R = Result<(), Box<dyn std::error::Error>>;

fn cid(id: &str) -> String {
    format!("mailcrane-cid://msg-1/{id}")
}

fn opts(allow_remote_content: bool) -> SanitizeOptions {
    SanitizeOptions {
        allow_remote_content,
        cid_url: cid,
    }
}

// `UnsanitisedHtml::new` is crate-private, so build one the way the app does:
// by parsing a message.
fn unsanitised(html: &str) -> UnsanitisedHtml {
    let raw = format!(
        "Subject: t\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n",
        b64(html.as_bytes())
    );
    mailcrane_mime::parse_message(raw.as_bytes())
        .ok()
        .and_then(|m| m.text_html)
        .unwrap_or_else(unsanitised_fallback)
}

fn unsanitised_fallback() -> UnsanitisedHtml {
    // An empty body parses to no HTML; use a trivial message instead.
    let raw = b"Subject: t\r\nContent-Type: text/html\r\n\r\n<p>x</p>\r\n";
    mailcrane_mime::parse_message(raw)
        .ok()
        .and_then(|m| m.text_html)
        .expect("trivial HTML message parses")
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk.first().copied().unwrap_or(0),
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn run(html: &str, allow: bool) -> SanitizedHtml {
    sanitize_html(&unsanitised(html), &opts(allow))
}

/// Walks the tags in sanitiser output, quote-aware. Returns (tag name,
/// attributes with raw values).
fn tags(html: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut found = Vec::new();
    let b = html.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        let start = j;
        while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
            j += 1;
        }
        let name = html[start..j].to_ascii_lowercase();
        let mut attrs = Vec::new();
        while j < b.len() && b[j] != b'>' {
            while j < b.len() && (b[j].is_ascii_whitespace() || b[j] == b'/') {
                j += 1;
            }
            let s = j;
            while j < b.len() && !b[j].is_ascii_whitespace() && !matches!(b[j], b'=' | b'>') {
                j += 1;
            }
            let an = html[s..j].to_ascii_lowercase();
            let mut val = String::new();
            if j < b.len() && b[j] == b'=' {
                j += 1;
                if j < b.len() && (b[j] == b'"' || b[j] == b'\'') {
                    let q = b[j];
                    let vs = j + 1;
                    j = vs;
                    while j < b.len() && b[j] != q {
                        j += 1;
                    }
                    val = html[vs..j.min(b.len())].to_owned();
                    j += 1;
                } else {
                    let vs = j;
                    while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                        j += 1;
                    }
                    val = html[vs..j].to_owned();
                }
            }
            if !an.is_empty() {
                attrs.push((an, val));
            }
        }
        found.push((name, attrs));
        i = j + 1;
    }
    found
}

fn decode_entities(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let Some(end) = rest.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let ch = if let Some(h) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
            u32::from_str_radix(h, 16).ok().and_then(char::from_u32)
        } else if let Some(d) = ent.strip_prefix('#') {
            d.parse().ok().and_then(char::from_u32)
        } else {
            match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "Tab" => Some('\t'),
                "NewLine" => Some('\n'),
                _ => None,
            }
        };
        match ch {
            Some(c) => out.push(c),
            None => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

const BAD_TAGS: &[&str] = &[
    "script", "iframe", "object", "embed", "form", "input", "button", "textarea", "select", "meta",
    "link", "base", "svg", "math", "video", "audio", "style", "frame", "frameset", "applet",
];

/// The safety checks every output must pass.
fn assert_safe(name: &str, out: &SanitizedHtml) {
    let lower = out.html.to_ascii_lowercase();
    assert!(!lower.contains("<script"), "{name}: <script in {lower}");
    assert!(!lower.contains("<iframe"), "{name}: <iframe in {lower}");
    assert!(!lower.contains('\0'), "{name}: NUL in output");
    for (tag, attrs) in tags(&out.html) {
        let tag = tag.trim_start_matches('/');
        assert!(!BAD_TAGS.contains(&tag), "{name}: <{tag}> in {lower}");
        for (attr, value) in attrs {
            assert!(
                !attr.starts_with("on"),
                "{name}: attribute {attr} in {lower}"
            );
            assert!(
                !matches!(
                    attr.as_str(),
                    "id" | "name" | "srcset" | "target" | "formaction"
                ),
                "{name}: attribute {attr} in {lower}"
            );
            // Decode entities (twice, for double encoding), drop whitespace
            // and control characters, and lowercase.
            let v: String = decode_entities(&decode_entities(&value))
                .chars()
                .filter(|c| !c.is_whitespace() && !c.is_control())
                .collect::<String>()
                .to_ascii_lowercase();
            for bad in [
                "javascript:",
                "vbscript:",
                "data:text",
                "data:image/svg",
                "expression(",
                "url(",
                "@import",
            ] {
                assert!(!v.contains(bad), "{name}: {bad} in {attr}={value}");
            }
            if attr == "href" {
                assert!(
                    v.starts_with("https:") || v.starts_with("http:") || v.starts_with("mailto:"),
                    "{name}: href={value}"
                );
            }
        }
    }
}

fn fixture_dir() -> String {
    format!(
        "{}/../../../tests/fixtures/html",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn read_fixture(name: &str) -> Result<String, Box<dyn std::error::Error>> {
    let bytes = std::fs::read(format!("{}/{name}", fixture_dir()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[test]
fn sanitize_xss_fixture_suite() -> R {
    let mut count = 0;
    for entry in std::fs::read_dir(fixture_dir())? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("xss-") {
            continue;
        }
        count += 1;
        let html = read_fixture(name)?;
        for allow in [false, true] {
            let out = run(&html, allow);
            assert_safe(name, &out);
            // Idempotent on every attack sample too.
            let again = sanitize_html(&unsanitised(&out.html), &opts(allow));
            assert_eq!(again.html, out.html, "{name}: not idempotent");
        }
    }
    assert!(count >= 40, "only {count} XSS fixtures");
    Ok(())
}

/// #1266: closing tags html5ever ignores or reads as text don't hide deep
/// nesting from the plain-text fallback.
#[test]
fn sanitize_deep_nesting_behind_ignored_closers_falls_back() -> R {
    let html = read_fixture("deep-ignored-closers.html")?;
    let out = run(&html, false);
    assert!(
        out.html.starts_with("<pre>"),
        "{}",
        out.html.get(..80).unwrap_or_default()
    );
    assert!(out.html.contains("deep text"));
    Ok(())
}

/// #1530: a thousand levels, then a hundred thousand cheap end tags, each
/// a walk of the whole stack in html5ever: past the work budget, the
/// sanitiser falls back to plain text, with no links.
#[test]
fn sanitize_many_tags_under_deep_nesting_falls_back() -> R {
    let html = read_fixture("costly-closers-under-deep-nesting.html")?;
    let out = run(&html, false);
    assert!(
        out.html.starts_with("<pre>"),
        "{}",
        out.html.get(..80).unwrap_or_default()
    );
    assert!(out.html.contains("deep text"));
    assert!(out.links.is_empty());
    Ok(())
}

/// #1531, #1533, #1534: formatting elements html5ever would open again in
/// every paragraph, a tag with too many attributes, and one long text full
/// of ampersands fall back to plain text, with no links.
#[test]
fn sanitize_costly_formatting_and_attributes_fall_back() -> R {
    for (fixture, text) in [
        ("costly-reopened-formatting.html", "reopened text"),
        ("costly-attributes-on-one-tag.html", "attribute text"),
        (
            "costly-references-in-one-text.html",
            "reference text &amp;&amp;",
        ),
    ] {
        let html = read_fixture(fixture)?;
        let out = run(&html, false);
        assert!(
            out.html.starts_with("<pre>"),
            "{fixture}: {}",
            out.html.get(..80).unwrap_or_default()
        );
        assert!(out.html.contains(text), "{fixture}");
        assert!(out.links.is_empty(), "{fixture}");
    }
    Ok(())
}

/// #1534: one text node of a million character references falls back to
/// plain text; the same references in short paragraphs stay HTML.
#[test]
fn sanitize_long_runs_of_references_fall_back() {
    let out = run(&format!("<p>x{}</p>", "&amp;".repeat(1_000_000)), false);
    assert!(out.html.starts_with("<pre>x&amp;&amp;"));
    let out = run(&"<p>a&amp;b</p>".repeat(100_000), false);
    assert!(out.html.starts_with("<p>a&amp;b</p>"));
}

/// #1530: the sanitiser itself grows about linearly on the hostile shapes,
/// a thousand levels and then cheap tags, in HTML and in text html5ever
/// may read as markup: 16 times the bytes take at most 64 times as long.
/// Before the work budget, the 4 MiB `</p>` input took about 7 s (release).
#[test]
fn sanitize_many_tags_under_deep_nesting_is_about_linear() {
    let shapes: [(&str, &str); 3] = [
        ("x", "</p><li>y<br>"),
        ("<math><annotation-xml encoding=\"&amp;\"><style>", "</p>"),
        ("<span>", "<br>"),
    ];
    for (head, tag) in shapes {
        let make = |len: usize| {
            let mut s = "<div>".repeat(1000);
            s.push_str(head);
            while s.len() < len {
                s.push_str(tag);
            }
            unsanitised(&s)
        };
        let time = |html: &UnsanitisedHtml| {
            (0..3)
                .map(|_| {
                    let start = std::time::Instant::now();
                    let _ = sanitize_html(html, &opts(false));
                    start.elapsed()
                })
                .min()
                .unwrap_or_default()
        };
        let small = make(256 * 1024);
        let big = make(4 * 1024 * 1024);
        let took_small = time(&small);
        let took_big = time(&big);
        assert!(
            took_big < took_small * 64 + std::time::Duration::from_millis(20),
            "{tag}: 256 KiB: {took_small:?}, 4 MiB: {took_big:?}"
        );
    }
}

/// #1296: a shallow newsletter with a big minified script and stylesheet,
/// full of `i<n` and `a<b`, keeps its HTML rather than falling back to text.
#[test]
fn sanitize_big_shallow_script_keeps_the_html() -> R {
    let html = read_fixture("shallow-big-script.html")?;
    let out = run(&html, false);
    assert!(
        !out.html.starts_with("<pre>"),
        "{}",
        out.html.get(..80).unwrap_or_default()
    );
    assert!(out.html.contains("<p>The week in review</p>"));
    assert!(!out.html.contains("i&lt;n") && !out.html.contains("i<n"));
    Ok(())
}

/// #1336: the same under an unclosed SVG `<foreignObject>`: the tags in
/// the stylesheet there don't count either.
#[test]
fn sanitize_big_style_under_a_foreign_object_keeps_the_html() -> R {
    let html = read_fixture("shallow-foreign-object-big-style.html")?;
    let out = run(&html, false);
    assert!(
        !out.html.starts_with("<pre>"),
        "{}",
        out.html.get(..80).unwrap_or_default()
    );
    assert!(out.html.contains("<p>The week in review</p>"));
    Ok(())
}

/// #1336 self-review: html5ever closes the `<foreignObject>` the model
/// keeps open, so the `<style>` after it is SVG and its `<div>`s nest; the
/// nesting still counts.
#[test]
fn sanitize_deep_style_after_a_closed_foreign_object_falls_back() -> R {
    let html = read_fixture("deep-style-after-a-closed-foreign-object.html")?;
    let out = run(&html, false);
    assert!(
        out.html.starts_with("<pre>"),
        "{}",
        out.html.get(..80).unwrap_or_default()
    );
    assert!(out.html.contains("deep text"));
    Ok(())
}

/// #1359: an `<a>` inside a `<select>` takes the old `<a>` out of the middle
/// of the stack while what it holds stays open; the nesting still counts.
#[test]
fn sanitize_deep_a_in_select_falls_back() -> R {
    let html = read_fixture("deep-a-in-select.html")?;
    let out = run(&html, false);
    assert!(
        out.html.starts_with("<pre>"),
        "{}",
        out.html.get(..80).unwrap_or_default()
    );
    assert!(out.html.contains("deep text"));
    Ok(())
}

/// #1754, #1773: a misnested `<a>` beside a `<select>`, repeated, nests two
/// levels deeper each round; the depth guard used to count it too low.
#[test]
fn sanitize_deep_misnested_a_beside_select_falls_back() -> R {
    let html = read_fixture("deep-misnested-a-beside-select.html")?;
    let out = run(&html, false);
    assert!(
        out.html.starts_with("<pre>"),
        "{}",
        out.html.get(..80).unwrap_or_default()
    );
    assert!(out.html.contains("deep text"));
    Ok(())
}

/// #1296 round 2: a second `<a>` under eight `<div>`s leaves a clone of the
/// first on the list; repeated, the clones pile up past the limit.
#[test]
fn sanitize_misnested_a_under_eight_divs_falls_back() -> R {
    let html = read_fixture("misnested-a-under-eight-divs.html")?;
    let out = run(&html, false);
    assert!(
        out.html.starts_with("<pre>"),
        "{}",
        out.html.get(..80).unwrap_or_default()
    );
    assert!(out.html.contains("deep text"));
    Ok(())
}

/// #1645: a `<nobr>` copy opened again under a `<button>` and closed takes
/// the `<svg>` above it off the stack; one level past the limit, it falls
/// back.
#[test]
fn sanitize_deep_adopted_nobr_copy_falls_back() -> R {
    let html = read_fixture("deep-adopted-nobr-copy.html")?;
    let out = run(&html, false);
    assert!(
        out.html.starts_with("<pre>"),
        "{}",
        out.html.get(..80).unwrap_or_default()
    );
    assert!(out.html.contains("deep text"));
    Ok(())
}

/// #1354: options after a paragraph left in a `<font>` stay siblings, so a
/// long list keeps its HTML.
#[test]
fn sanitize_reopened_options_keep_the_html() -> R {
    let html = read_fixture("shallow-reopened-options.html")?;
    let out = run(&html, false);
    assert!(
        !out.html.starts_with("<pre>"),
        "{}",
        out.html.get(..80).unwrap_or_default()
    );
    assert!(out.html.contains("<p>end</p>"));
    Ok(())
}

#[test]
fn sanitize_script_and_style_contents_are_removed() {
    let out = run(
        "<p>a</p><script>steal()</script><style>p{color:red}</style><p>b</p>",
        false,
    );
    assert_eq!(out.html, "<p>a</p><p>b</p>");
}

#[test]
fn sanitize_links_get_rel_and_lose_target() {
    let out = run(
        "<a href=\"https://example.org/\" target=\"_blank\" rel=\"opener\">x</a>",
        false,
    );
    assert_eq!(
        out.html,
        "<a href=\"https://example.org/\" rel=\"noopener noreferrer\">x</a>"
    );
}

#[test]
fn sanitize_href_schemes() {
    let out = run(
        "<a href=\"mailto:ann@example.org\">m</a><a href=\"http://example.org/\">h</a><a href=\"/relative\">r</a><a href=\"ftp://example.org/\">f</a><a href=\"cid:x\">c</a>",
        false,
    );
    assert!(out.html.contains("href=\"mailto:ann@example.org\""));
    assert!(out.html.contains("href=\"http://example.org/\""));
    assert!(!out.html.contains("relative"));
    assert!(!out.html.contains("ftp:"));
    assert!(!out.html.contains("cid:"));
}

#[test]
fn sanitize_remote_images_removed_and_counted_by_default() {
    let out = run(
        "<img src=\"https://example.org/a.png\" alt=\"a\" width=\"100\"><img src=\"http://example.org/b.png\">",
        false,
    );
    assert_eq!(out.remote_resources_blocked, 2);
    assert_eq!(out.trackers_removed, 0);
    assert!(!out.html.contains("example.org"));
    assert!(out.html.contains("alt=\"a\""));
}

#[test]
fn sanitize_remote_images_kept_when_allowed() {
    let out = run(
        "<img src=\"https://example.org/a.png\" width=\"100\">",
        true,
    );
    assert_eq!(out.remote_resources_blocked, 0);
    assert!(out.html.contains("src=\"https://example.org/a.png\""));
}

#[test]
fn sanitize_cid_images_are_rewritten() {
    for allow in [false, true] {
        let out = run("<img src=\"cid:logo@example.org\" alt=\"l\">", allow);
        assert_eq!(out.remote_resources_blocked, 0);
        assert!(
            out.html
                .contains("src=\"mailcrane-cid://msg-1/logo@example.org\""),
            "{}",
            out.html
        );
    }
    let out = run("<img src=\"CID:%3Ca%2Bb@example.org%3E\">", false);
    assert!(out
        .html
        .contains("src=\"mailcrane-cid://msg-1/a+b@example.org\""));
}

#[test]
fn sanitize_bad_cid_scheme_drops_the_image_source() {
    let o = SanitizeOptions {
        allow_remote_content: true,
        cid_url: |id| format!("javascript:{id}"),
    };
    let out = sanitize_html(&unsanitised("<img src=\"cid:a@example.org\">"), &o);
    assert!(!out.html.contains("javascript"));
    assert!(!out.html.contains("src"));
}

#[test]
fn sanitize_data_images_allowed_only_for_raster_types() {
    let ok = run("<img src=\"data:image/png;base64,iVBORw0KGgo=\">", false);
    assert!(ok
        .html
        .contains("src=\"data:image/png;base64,iVBORw0KGgo=\""));
    for bad in [
        "data:image/svg+xml;base64,PHN2Zz4=",
        "data:text/html;base64,PHA+",
        "data:image/png",
    ] {
        let out = run(&format!("<img src=\"{bad}\">"), true);
        assert!(!out.html.contains("data:"), "{bad}: {}", out.html);
    }
}

#[test]
fn sanitize_trackers_removed_in_both_modes() {
    let html = concat!(
        "<img src=\"https://example.net/a.gif\" width=\"1\" height=\"1\">",
        "<img src=\"https://example.net/b.gif\" width=\"2px\">",
        "<img src=\"https://example.net/c.gif\" height=\"0\">",
        "<img src=\"https://example.net/d.gif\" style=\"display:none\">",
        "<img src=\"https://example.net/e.gif\" style=\"visibility: hidden\">",
        "<img src=\"https://example.net/f.gif\" style=\"opacity:0\">",
        "<img src=\"https://example.net/g.gif\" style=\"width:1px;height:1px\">",
        "<img src=\"cid:pixel@example.org\" width=\"1\" height=\"1\">",
        "<img src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\" width=\"1\">",
        "<p>text</p>"
    );
    for allow in [false, true] {
        let out = run(html, allow);
        assert_eq!(out.trackers_removed, 9, "allow={allow}: {}", out.html);
        assert_eq!(out.remote_resources_blocked, 0);
        assert_eq!(out.html, "<p>text</p>");
    }
}

#[test]
fn sanitize_normal_sized_images_are_not_trackers() {
    let out = run(
        "<img src=\"https://example.org/a.png\" width=\"3\" height=\"3\"><img src=\"https://example.org/b.png\" width=\"50%\">",
        true,
    );
    assert_eq!(out.trackers_removed, 0);
    assert_eq!(out.html.matches("<img").count(), 2);
}

#[test]
fn sanitize_css_is_filtered() {
    let out = run(
        "<p style=\"color: red; position:fixed; background-color:rgb(1,2,3); background:url(https://example.org/x.png); width:expression(1); font-family:'Helvetica Neue',Arial\">x</p>",
        true,
    );
    assert!(out.html.contains("color:red"));
    assert!(out.html.contains("background-color:rgb(1,2,3)"));
    assert!(out.html.contains("font-family:'Helvetica Neue',Arial"));
    for gone in ["position", "url", "expression", "example.org"] {
        assert!(!out.html.contains(gone), "{gone} in {}", out.html);
    }
}

#[test]
fn sanitize_real_world_newsletter() -> R {
    let html = read_fixture("newsletter.html")?;
    let blocked = run(&html, false);
    assert_safe("newsletter", &blocked);
    assert_eq!(blocked.trackers_removed, 3);
    assert_eq!(blocked.remote_resources_blocked, 1);
    assert!(blocked
        .html
        .contains("mailcrane-cid://msg-1/logo@example.org"));
    assert!(blocked.html.contains("Weekly digest"));
    assert!(blocked.html.contains("href=\"mailto:ann@example.org\""));
    assert!(!blocked.html.contains("header.png"));

    let allowed = run(&html, true);
    assert_safe("newsletter", &allowed);
    assert_eq!(allowed.trackers_removed, 3);
    assert_eq!(allowed.remote_resources_blocked, 0);
    assert!(allowed
        .html
        .contains("https://example.org/images/header.png"));
    Ok(())
}

#[test]
fn sanitize_inline_data_image_fixture() -> R {
    let out = run(&read_fixture("inline-data-image.html")?, false);
    assert!(out.html.contains("data:image/png;base64,iVBORw0KGgo="));
    Ok(())
}

#[test]
fn sanitize_debug_does_not_print_content() {
    let out = run("<p>secret text</p>", false);
    assert!(!format!("{out:?}").contains("secret"));
}

fn tracker_fixture(name: &str) -> Result<String, Box<dyn std::error::Error>> {
    read_fixture(&format!("trackers/{name}"))
}

fn known(service: &str, domain: &str) -> TrackerHit {
    TrackerHit {
        domain: domain.into(),
        kind: TrackerKind::KnownService(service.into()),
    }
}

#[test]
fn sanitize_known_tracking_services_removed_in_both_modes() -> R {
    let html = tracker_fixture("known-services.html")?;
    for allow in [false, true] {
        let out = run(&html, allow);
        assert_eq!(
            out.html.matches("<img").count(),
            0,
            "allow={allow}: {}",
            out.html
        );
        assert_eq!(out.trackers_removed, 6);
        assert_eq!(out.remote_resources_blocked, 0);
        assert_eq!(
            out.trackers,
            vec![
                known("Mailchimp", "list-manage.com"),
                known("SendGrid (Twilio)", "sendgrid.net"),
                known("Amazon SES", "awstrack.me"),
                known("Substack", "substackcdn.com"),
                known("LinkedIn", "linkedin.com"),
            ],
            "allow={allow}"
        );
        // Nothing left to find the second time.
        let again = sanitize_html(&unsanitised(&out.html), &opts(allow));
        assert!(again.trackers.is_empty());
        assert_eq!(again.html, out.html);
    }
    Ok(())
}

/// #1267: a long image style still finds the pixel and the held-open size, quickly.
#[test]
fn sanitize_long_image_styles_check_quickly() -> R {
    let html = tracker_fixture("long-style.html")?;
    let start = std::time::Instant::now();
    let out = run(&html, true);
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(out.trackers_removed, 1);
    assert_eq!(
        out.trackers,
        vec![TrackerHit {
            domain: "stats.example.net".into(),
            kind: TrackerKind::Tiny
        }]
    );
    assert!(out.html.contains("banner.png"));
    Ok(())
}

#[test]
fn sanitize_tiny_and_hidden_images_reported_by_host() -> R {
    let html = tracker_fixture("size-and-hidden.html")?;
    for allow in [false, true] {
        let out = run(&html, allow);
        assert_eq!(out.trackers_removed, 4, "allow={allow}");
        assert_eq!(
            out.trackers,
            vec![
                TrackerHit {
                    domain: "stats.example.net".into(),
                    kind: TrackerKind::Tiny
                },
                TrackerHit {
                    domain: "img.example.org".into(),
                    kind: TrackerKind::Hidden
                },
                TrackerHit {
                    domain: String::new(),
                    kind: TrackerKind::Tiny
                },
            ]
        );
        // The real photo stays (blocked or shown per the setting).
        assert_eq!(out.html.matches("<img").count(), 1);
        assert_eq!(out.remote_resources_blocked, u32::from(!allow));
    }
    Ok(())
}

#[test]
fn sanitize_real_images_on_a_tracker_domain_are_kept() -> R {
    let html = tracker_fixture("cdn-content.html")?;
    let out = run(&html, true);
    assert_eq!(out.html.matches("<img").count(), 3, "{}", out.html);
    assert!(out.html.contains("substackcdn.com/image/fetch"));
    assert_eq!(out.trackers, vec![known("Substack", "substackcdn.com")]);
    let blocked = run(&html, false);
    assert_eq!(blocked.remote_resources_blocked, 3);
    assert_eq!(blocked.trackers_removed, 1);
    Ok(())
}

#[test]
fn sanitize_collects_link_text() -> R {
    let html = read_fixture("link-mismatch.html")?;
    let out = run(&html, false);
    let find = |href: &str| {
        out.links
            .iter()
            .find(|l| l.href == href)
            .map(|l| l.text.as_str())
    };
    assert_eq!(out.links.len(), 8);
    assert_eq!(
        find("https://example.net/login"),
        Some("https://example.com/login")
    );
    assert_eq!(
        find("https://example.com@example.net/"),
        Some("Open your account")
    );
    // Tags removed and whitespace collapsed.
    assert_eq!(find("http://example.org/news"), Some("Read the news"));
    Ok(())
}

#[test]
fn sanitize_link_collection_is_capped_and_changes_nothing() {
    let many = "<a href=\"https://example.org/\">x</a>".repeat(600);
    let out = run(&many, false);
    assert_eq!(out.links.len(), mailcrane_mime::MAX_LINKS);
    let long = format!("<a href=\"https://example.org/\">{}</a>", "y".repeat(1000));
    let out = run(&long, false);
    // Cut, and marked as cut (#2270).
    assert_eq!(
        out.links[0].text,
        format!(
            "{}{}",
            "y".repeat(mailcrane_mime::MAX_LINK_TEXT_CHARS),
            mailcrane_mime::LINK_TEXT_CUT
        )
    );
    let exact = format!("<a href=\"https://example.org/\">{}</a>", "y".repeat(200));
    assert_eq!(run(&exact, false).links[0].text, "y".repeat(200));
    // Unclosed, stray and href-less anchors don't panic or leak into the list.
    let odd = run(
        "</a><a href=\"https://example.org/\">open<a>none</a></a><a href=\"mailto:a@example.org\">m",
        false,
    );
    assert_eq!(odd.links.len(), 2);
}

/// #2270: the 501st link isn't collected, so the list can't hold its text;
/// the app's link check warns on every tap when the list is full.
#[test]
fn a_link_past_the_cap_is_not_in_the_list() {
    let mut html: String = (0..mailcrane_mime::MAX_LINKS)
        .map(|i| format!("<a href=\"https://example.org/{i}\">Item {i}</a> "))
        .collect();
    html.push_str("<a href=\"https://example.net/login\">https://example.com/login</a>");
    let out = run(&html, false);
    assert_eq!(out.links.len(), mailcrane_mime::MAX_LINKS);
    assert!(out
        .links
        .iter()
        .all(|l| l.href != "https://example.net/login"));
}

// #2265: inside a `<td>` or `<caption>` the tree builder keeps the outer
// `<a>` open, so links nest in the sanitised output; the text after the
// inner link belongs to the outer one, as a tap on it opens the outer href.

/// `(href, text)` of each collected link, in order.
fn link_pairs(out: &SanitizedHtml) -> Vec<(&str, &str)> {
    out.links
        .iter()
        .map(|l| (l.href.as_str(), l.text.as_str()))
        .collect()
}

#[test]
fn link_text_after_a_table_inside_a_link_goes_to_the_outer_link() {
    let out = run(
        "<a href=\"https://example.net/x\"><table><tr><td>\
         <a href=\"https://example.net/y\"></a></td></tr></table>\
         https://example.com/login</a>",
        false,
    );
    assert_eq!(
        link_pairs(&out),
        vec![
            ("https://example.net/x", "https://example.com/login"),
            ("https://example.net/y", ""),
        ],
        "{}",
        out.html
    );
    // The inner link's own text stays its own; upper-case tags the same.
    let out = run(
        "<A HREF=\"https://example.net/x\"><TABLE><TR><TD>\
         <A HREF=\"https://example.net/y\">y</A ></TD></TR></TABLE>\
         https://example.com/login</A >",
        false,
    );
    assert_eq!(
        link_pairs(&out),
        vec![
            ("https://example.net/x", "https://example.com/login"),
            ("https://example.net/y", "y"),
        ],
        "{}",
        out.html
    );
}

#[test]
fn link_text_after_a_caption_inside_a_link_goes_to_the_outer_link() {
    let out = run(
        "<a href=\"https://example.net/x\"><table><caption>\
         <a href=\"https://example.net/y\">y</a></caption></table>\
         https://example.com/login</a>",
        false,
    );
    assert_eq!(
        link_pairs(&out),
        vec![
            ("https://example.net/x", "https://example.com/login"),
            ("https://example.net/y", "y"),
        ],
        "{}",
        out.html
    );
}

#[test]
fn link_text_after_a_table_inside_a_link_two_tables_deep() {
    let out = run(
        "<a href=\"https://x.example/\"><table><tr><td>\
         <a href=\"https://y.example/\"><table><tr><td>\
         <a href=\"https://z.example/\"></a></td></tr></table>T2</a>\
         </td></tr></table>T1</a>",
        false,
    );
    assert_eq!(
        link_pairs(&out),
        vec![
            ("https://x.example/", "T1"),
            ("https://y.example/", "T2"),
            ("https://z.example/", ""),
        ],
        "{}",
        out.html
    );
}

#[test]
fn link_text_after_a_table_href_less_inner_anchor_text_goes_to_outer() {
    let out = run(
        "<a href=\"https://example.net/x\"><table><tr><td>\
         <a>https://example.com/</a></td></tr></table>login</a>",
        false,
    );
    assert_eq!(
        link_pairs(&out),
        vec![("https://example.net/x", "https://example.com/ login")],
        "{}",
        out.html
    );
}

#[test]
fn link_text_after_a_table_unclosed_and_stray_anchors() {
    // The inner link never closes before the outer `</a>`, and stray `</a>`
    // close nothing: the tree builder decides the nesting, the collector
    // follows its output.
    let out = run(
        "</a></a><a href=\"https://example.net/x\"><table><tr><td>\
         <a href=\"https://example.net/y\">y</td></tr></table>\
         https://example.com/<br>login</a></a>",
        false,
    );
    assert_eq!(
        link_pairs(&out),
        vec![
            ("https://example.net/x", "https://example.com/ login"),
            ("https://example.net/y", "y"),
        ],
        "{}",
        out.html
    );
    // Entities after the table still decode in the outer link's text.
    let out = run(
        "<a href=\"https://example.net/x\"><table><tr><td>\
         <a href=\"https://example.net/y\">y</a></td></tr></table>\
         https://example&#46;com/login&amp;x</a>",
        false,
    );
    assert_eq!(
        out.links.first().map(|l| l.text.as_str()),
        Some("https://example.com/login&x"),
        "{}",
        out.html
    );
}

/// #2265 review: outside a `<td>`, `<th>` or `<caption>`, a nested `<a>`
/// closes the open one, so the text after it is in no link: no false
/// warning for the outer link. `<marquee>` is a marker to the parser, but
/// the sanitiser unwraps it, so in the HTML the WebView gets the inner
/// `<a>` closes the outer one there too.
#[test]
fn link_text_after_a_nested_link_outside_a_cell_is_in_no_link() {
    for (label, html) in [
        (
            "div",
            "<a href=\"https://example.net/x\">A<div><a href=\"https://example.net/y\">B</a>https://example.com/</div></a>",
        ),
        (
            "marquee",
            "<a href=\"https://example.net/x\">A<marquee><a href=\"https://example.net/y\">B</a></marquee>https://example.com/</a>",
        ),
    ] {
        let out = run(html, false);
        let x: Vec<&str> = out
            .links
            .iter()
            .filter(|l| l.href == "https://example.net/x")
            .map(|l| l.text.as_str())
            .collect();
        assert!(
            x.iter().all(|t| !t.contains("example.com")),
            "{label}: {x:?} {}",
            out.html
        );
        assert_eq!(x.first().copied(), Some("A"), "{label}: {}", out.html);
    }
}

/// #2265 review: inside a `<th>` the outer link stays open, as in a `<td>`.
#[test]
fn link_text_after_a_table_header_cell_goes_to_the_outer_link() {
    let out = run(
        "<a href=\"https://example.net/x\"><table><tr><th>\
         <a href=\"https://example.net/y\">y</a></th></tr></table>\
         https://example.com/login</a>",
        false,
    );
    assert_eq!(
        link_pairs(&out),
        vec![
            ("https://example.net/x", "https://example.com/login"),
            ("https://example.net/y", "y"),
        ],
        "{}",
        out.html
    );
}

/// #2265 review: a link 70 tables deep is still collected, with its own text.
#[test]
fn link_text_after_a_table_seventy_links_deep() {
    let depth = 70;
    let html = format!(
        "{}<a href=\"https://example.org/evil\">https://example.com/login</a>{}",
        "<a href=\"https://example.net/\"><table><tr><td>".repeat(depth),
        "</td></tr></table>t</a>".repeat(depth)
    );
    let out = run(&html, false);
    assert_eq!(out.links.len(), depth + 1, "{}", out.html);
    assert_eq!(
        out.links.last().map(|l| (l.href.as_str(), l.text.as_str())),
        Some(("https://example.org/evil", "https://example.com/login")),
    );
    assert!(out.links.iter().take(depth).all(|l| l.text == "t"));
}

#[test]
fn link_text_after_a_table_hidden_inner_link_stays_hidden() {
    let out = run(
        "<a href=\"https://example.net/x\">shop<table><tr><td>\
         <a href=\"https://example.net/y\"><span style=\"color:#fff\">https://example.com/</span></a>\
         </td></tr></table>now</a>",
        false,
    );
    let inner = out
        .links
        .iter()
        .find(|l| l.href == "https://example.net/y")
        .map(|l| l.text.as_str());
    // White on white: nothing seen, the full text second, as before #2265.
    let sep = mailcrane_mime::LINK_TEXT_PARTS;
    assert_eq!(
        inner.map(str::to_owned),
        Some(format!("{sep}https://example.com/")),
        "{}",
        out.html
    );
    assert_eq!(
        out.links.first().map(|l| l.text.as_str()),
        Some("shop now"),
        "{}",
        out.html
    );
}

/// #2401: link text hidden with a colour keyword or `none` is kept by the
/// sanitiser on purpose and read as a browser draws it (CSS Color 4 §4.4,
/// §6.2, §6.4): nothing seen, the full text second. Shown cases stay one part.
#[test]
fn link_text_hidden_with_a_colour_keyword_is_not_seen() {
    let sep = mailcrane_mime::LINK_TEXT_PARTS;
    let link = |style: &str| {
        let out = run(
            &format!(
                "<a href=\"https://example.net/x\" style=\"{style}\">https://example.com/</a>"
            ),
            false,
        );
        (
            out.links
                .first()
                .map(|l| l.text.clone())
                .unwrap_or_default(),
            out.html,
        )
    };
    let mut wrong = Vec::new();
    for style in [
        "background-color:currentcolor",
        "background:currentcolor",
        "color:#fff;background-color:currentcolor",
        "background-color:currentcolor;color:red",
        "color:canvas",
        "color:Field",
        "color:window",
        "background-color:canvastext;color:canvastext",
        "color:fieldtext;background-color:windowtext",
        "color:hsl(none 0% 100%)",
        "color:rgb(none none none / none);background-color:#000",
        "color:rgb(255 255 255 / none)",
        "color:accentcolor;background-color:accentcolor",
        "color:rgb(from white r g b);background-color:rgb(from white r g b)",
        "color:#fff;color:hsl(none,0%,100%)",
        // Review round 1: relative colours a browser draws white on white.
        "color:#fff;color:rgb(from accentcolor 255 255 255 / 1)",
        "color:rgb(from currentcolor 255 255 255)",
        "color:#fff;background-color:rgb(from currentcolor r g b / 0.9)",
        "color:rgb(from rgb(from rgb(from rgb(from rgb(from white r g b) r g b) r g b) r g b) r g b)",
        "color:rgb(from#fff r g b)",
        "color:rgb(from rgb(255 255 255)r g b)",
    ] {
        let (text, html) = link(style);
        if text != format!("{sep}https://example.com/") {
            wrong.push(format!("shown: {style}: {text:?} in {html}"));
        }
    }
    for style in [
        "color:hsl(none 100% 50%)",
        "color:accentcolor",
        "background-color:Canvas",
        // Documented choice: Canvas is the light page's white, shown on blue.
        "color:canvas;background-color:#0057b8",
        "color:#fff;color:rgb(from black r g b)",
    ] {
        let (text, html) = link(style);
        if text != "https://example.com/" {
            wrong.push(format!("hidden: {style}: {text:?} in {html}"));
        }
    }
    // Nested: the cell's box is white, the bold text black on it.
    let out = run(
        "<table><tr><td style=\"background-color:currentcolor;color:#fff\">\
         <a href=\"https://example.net/x\"><b style=\"color:#000\">https://example.com/</b></a>\
         </td></tr></table>",
        false,
    );
    if out.links.first().map(|l| l.text.as_str()) != Some("https://example.com/") {
        wrong.push(format!("nested hidden: {:?}", out.links));
    }
    // Review round 1: `inherit` copies the cell's `currentcolor`, so the
    // link's own white is its background; and a relative colour from the
    // inherited white is resolved against it.
    for html in [
        "<table><tr><td style=\"background-color:currentcolor;color:#000\">\
         <a href=\"https://example.net/x\" style=\"color:#fff;background-color:inherit\">https://example.com/</a>\
         </td></tr></table>",
        "<div style=\"color:#fff\"><a href=\"https://example.net/x\" \
         style=\"color:rgb(from currentcolor r g b / 0.9)\">https://example.com/</a></div>",
    ] {
        let out = run(html, false);
        if out.links.first().map(|l| l.text.clone()) != Some(format!("{sep}https://example.com/")) {
            wrong.push(format!("nested shown: {:?} in {}", out.links, out.html));
        }
    }
    // `inherit` copies its parent's value, not the cell's: the link's
    // background is transparent, so the bold text is white on the black cell.
    let out = run(
        "<table><tr><td style=\"background-color:currentcolor;color:#000\">\
         <a href=\"https://example.net/x\" style=\"color:#fff\"><b style=\"background-color:inherit\">https://example.com/</b></a>\
         </td></tr></table>",
        false,
    );
    if out.links.first().map(|l| l.text.as_str()) != Some("https://example.com/") {
        wrong.push(format!("inherit from the link hidden: {:?}", out.links));
    }
    // `background` keeps one plain keyword only (#958): with a second token
    // the declaration is dropped before the visibility check reads it.
    for style in [
        "background: currentcolor url(x)",
        "background:currentcolor no-repeat",
    ] {
        let (_, html) = link(style);
        if html.contains("currentcolor") {
            wrong.push(format!("kept: {style}: {html}"));
        }
    }
    // HTML colour attributes are legacy colours: `ffffff` is white.
    let out = run(
        "<a href=\"https://example.net/x\"><font color=\"ffffff\">https://example.com/</font></a>",
        false,
    );
    if out.links.first().map(|l| l.text.clone()) != Some(format!("{sep}https://example.com/")) {
        wrong.push(format!(
            "font color=ffffff shown: {:?} in {}",
            out.links, out.html
        ));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// #2408: text in `<a href>` is drawn in the link colour (the WebView's UA
/// rule `a:-webkit-any-link { color: -webkit-link }`: LinkText #0000EE,
/// VisitedText #551A8B), so a background of that colour hides it, and an
/// ancestor's colour doesn't reach it.
#[test]
fn link_text_is_read_in_the_link_colour() {
    let sep = mailcrane_mime::LINK_TEXT_PARTS;
    let text = |html: &str| {
        let out = run(html, false);
        (
            out.links
                .first()
                .map(|l| l.text.clone())
                .unwrap_or_default(),
            out.html,
        )
    };
    let mut wrong = Vec::new();
    // The issue's example: the reader sees only the bank's address.
    for bg in ["#0000ee", "#0000EE", "linktext", "#551a8b", "VisitedText"] {
        let (got, html) = text(&format!(
            "<a href=\"https://evil.example.net/\">https://bank.example.com/\
             <span style=\"background-color:{bg}\">.evil.example.net</span></a>"
        ));
        let want =
            format!("https://bank.example.com/{sep}https://bank.example.com/.evil.example.net");
        if got != want {
            wrong.push(format!("{bg}: {got:?} in {html}"));
        }
    }
    for html in [
        "<a href=\"https://example.net/x\" style=\"background-color:#0000ee\">https://example.com/</a>",
        "<a href=\"https://example.net/x\" style=\"background:currentcolor\">https://example.com/</a>",
        "<font color=\"#ffffff\"><a href=\"https://example.net/x\">\
         <span style=\"background-color:#0000ee\">https://example.com/</span></a></font>",
        "<div style=\"color:#fff\"><a href=\"https://example.net/x\" style=\"color:inherit\">https://example.com/</a></div>",
    ] {
        let (got, out) = text(html);
        if got != format!("{sep}https://example.com/") {
            wrong.push(format!("shown: {got:?} in {out}"));
        }
    }
    for html in [
        "<a href=\"https://example.net/x\">https://example.com/</a>",
        // An ancestor's white doesn't reach the link: blue on white.
        "<div style=\"color:#fff\"><a href=\"https://example.net/x\">https://example.com/</a></div>",
        "<div style=\"color:#fff\"><a href=\"https://example.net/x\" style=\"color:revert\">https://example.com/</a></div>",
        "<a href=\"https://example.net/x\" style=\"color:#fff\">\
         <span style=\"background-color:#0000ee\">https://example.com/</span></a>",
    ] {
        let (got, out) = text(html);
        if got != "https://example.com/" {
            wrong.push(format!("hidden: {got:?} in {out}"));
        }
    }
    // A `javascript:` href is dropped: no link, so no link colour and no
    // link text to check.
    let out = run(
        "<a href=\"javascript:alert(1)\"><span style=\"background-color:#0000ee\">x</span></a>",
        false,
    );
    if !out.links.is_empty() || out.html.contains("href") {
        wrong.push(format!("javascript: kept: {:?} in {}", out.links, out.html));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// #2406: a `background` shorthand with no colour resets the background to
/// transparent, so link text on it is read on what is behind it.
#[test]
fn a_background_shorthand_with_no_colour_hides_link_text() {
    let sep = mailcrane_mime::LINK_TEXT_PARTS;
    let out = run(
        "<a href=\"https://evil.example.net/\">https://bank.example.com/\
         <span style=\"color:#fff;background-color:#000;background:none\">.evil.example.net</span></a>",
        false,
    );
    assert_eq!(
        out.links.first().map(|l| l.text.clone()),
        Some(format!(
            "https://bank.example.com/{sep}https://bank.example.com/.evil.example.net"
        )),
        "{}",
        out.html
    );
    // Words with a hyphen never pass `is_colour`: the sanitiser drops them.
    let out = run(
        "<span style=\"color:#fff;background-color:#000;background:no-repeat\">x</span>",
        false,
    );
    assert!(!out.html.contains("no-repeat"), "{}", out.html);
}

/// #2407: Chromium's colour keywords, kept by the sanitiser on `color` and
/// `background-color`, are read as the WebView draws them: `-webkit-link`
/// is the link colour, so link text on it is hidden.
#[test]
fn webkit_colour_keywords_in_link_text_are_read() {
    let sep = mailcrane_mime::LINK_TEXT_PARTS;
    let mut wrong = Vec::new();
    for html in [
        "<a href=\"https://evil.example.net/\">https://bank.example.com/\
         <span style=\"color:-webkit-link;background-color:#0000ee\">.evil.example.net</span></a>",
        "<a href=\"https://evil.example.net/\">https://bank.example.com/\
         <span style=\"background-color:-webkit-link\">.evil.example.net</span></a>",
        "<a href=\"https://evil.example.net/\">https://bank.example.com/\
         <span style=\"COLOR:#000;color:-WebKit-Link;background-color:#0000ee\">.evil.example.net</span></a>",
    ] {
        let out = run(html, false);
        let got = out.links.first().map(|l| l.text.clone());
        let want = format!("https://bank.example.com/{sep}https://bank.example.com/.evil.example.net");
        if got.as_deref() != Some(want.as_str()) {
            wrong.push(format!("shown: {got:?} in {}", out.html));
        }
    }
    // `background` keeps only a letters-only colour word (#958): the
    // hyphen drops it before the check reads it.
    let out = run(
        "<a href=\"https://example.net/x\" style=\"background:-webkit-link\">https://example.com/</a>",
        false,
    );
    if out.html.contains("-webkit-link") {
        wrong.push(format!("background kept: {}", out.html));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Whether the span in `<a href><span style>` is read as hidden link text.
fn span_in_link_hidden(style: &str) -> (bool, String) {
    let sep = mailcrane_mime::LINK_TEXT_PARTS;
    let out = run(
        &format!(
            "<a href=\"https://evil.example.net/\">https://bank.example.com/\
             <span style=\"{style}\">.evil.example.net</span></a>"
        ),
        false,
    );
    let got = out
        .links
        .first()
        .map(|l| l.text.clone())
        .unwrap_or_default();
    let hidden =
        format!("https://bank.example.com/{sep}https://bank.example.com/.evil.example.net");
    (got == hidden, out.html)
}

/// #2419: with "Dark message bodies" on, the WebView darkens the page
/// (algorithmic darkening; measured on API 34, WebView 113.0.5672.136, in
/// #2439): dark text is drawn light and light backgrounds dark, each by its
/// own rule, and a plain link is drawn in #9E9EFF. Link text is hidden when
/// either the page's pair or the darkened pair looks alike. Each row is just
/// inside or just outside a threshold; the measured colours are in the
/// comments.
#[test]
fn link_text_hidden_by_darkened_bodies_is_read() {
    let mut wrong = Vec::new();
    for (style, hidden) in [
        // Dark text is drawn light: #606060 is #a9a9a9, on #a9a9a9 kept.
        ("color:#606060;background-color:#a9a9a9", true),
        ("color:#606060;background-color:#b6b6b6", false),
        // #808080 (brightness 128) is still inverted: #878787 on #898989.
        ("color:#808080;background-color:#898989", true),
        ("color:#808080;background-color:#a0a0a0", false),
        // #a0a0a0 (brightness 160) is kept as it is: #a0a0a0 on #898989.
        ("color:#a0a0a0;background-color:#898989", false),
        // A plain link is #9e9eff, and a background that light (brightness
        // 169) is kept, so the link on #9e9eff is hidden, and 24 away too.
        ("background-color:#9e9eff", true),
        ("background-color:#aaaaff", true),
        ("background-color:#abaaff", false),
        // VisitedText in dark, Chromium's #d0adf0 (not measured: a probe
        // can't visit a link): a visited link on it.
        ("background-color:#d0adf0", true),
        // `-webkit-activelink` is #ff9e9e in dark, `-webkit-link` #9e9eff.
        ("color:-webkit-activelink;background-color:#ff9e9e", true),
        ("color:-webkit-link;background-color:#9e9eff", true),
        // FieldText is white in dark; as a background, white is drawn #121212.
        ("color:#121212;background-color:fieldtext", false),
        // Field is #3b3b3b in dark, drawn as text in #d5d5d5; #d0d0d0
        // (brightness 208) is between the measured background thresholds,
        // so it may be kept: hidden.
        ("color:field;background-color:#d0d0d0", true),
        ("color:field;background-color:#c8c8c8", false),
        // The issue's example, judged by the measurement: #303030 is drawn
        // #e3e3e3 on #c8c8c8, 81 apart, so it reads (low contrast; the link
        // sheet shows the real destination either way).
        ("color:#303030;background-color:#c8c8c8", false),
        // Ordinary pairs stay visible.
        ("color:#000;background-color:#fff", false),
        ("color:#fff;background-color:#000", false),
        ("color:#333;background-color:#fff", false),
        ("color:#0000ee;background-color:#fff", false),
        ("color:#999999;background-color:#fff", false),
        ("color:#333;background-color:#f5f5f5", false),
        ("", false),
    ] {
        let (got, html) = span_in_link_hidden(style);
        if got != hidden {
            wrong.push(format!("{style}: hidden {got}, want {hidden}, in {html}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// #2419 review round 1: in the dark palette the page's text colour is
/// CanvasText, white (measured in #2439), and so is `color: initial`, so a
/// colour computed from `currentcolor` that inherits the page's or follows
/// `initial` starts from white there: `rgb(from currentcolor r 128 b)` is
/// #ff80ff, kept as it is, on #ff80ff.
#[test]
fn current_colour_from_the_dark_pages_text_is_read() {
    let sep = mailcrane_mime::LINK_TEXT_PARTS;
    let mut wrong = Vec::new();
    for (link_style, background, hidden) in [
        ("color:initial", "#ff80ff", true),
        ("color:inherit", "#ff80ff", true),
        ("color:unset", "#ff80ff", true),
        ("color:currentcolor", "#ff80ff", true),
        // Light: #008000 on #80ff80; dark: #ff80ff on it. Both read.
        ("color:initial", "#80ff80", false),
        ("color:inherit", "#80ff80", false),
    ] {
        let out = run(
            &format!(
                "<a href=\"https://evil.example.net/\" style=\"{link_style}\">\
                 https://bank.example.com/<span style=\"color:rgb(from currentcolor r 128 b);\
                 background-color:{background}\">.evil.example.net</span></a>"
            ),
            false,
        );
        let got = out
            .links
            .first()
            .map(|l| l.text.clone())
            .unwrap_or_default();
        let want =
            format!("https://bank.example.com/{sep}https://bank.example.com/.evil.example.net");
        if (got == want) != hidden {
            wrong.push(format!(
                "{link_style} on {background}: text {got:?}, want hidden {hidden}, in {}",
                out.html
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// #2419: darkening only adds hidden text: every pair that looks alike on
/// the page (within 24 summed over the channels) is still hidden.
#[test]
fn darkened_bodies_never_show_link_text_that_looks_alike() {
    let levels = [
        0u8, 17, 40, 64, 96, 128, 140, 150, 160, 192, 205, 213, 224, 240, 255,
    ];
    let mut wrong = Vec::new();
    for &t in &levels {
        for &b in &levels {
            for (dr, db) in [(0i16, 0i16), (8, -8), (-12, 12), (24, 0), (0, 25)] {
                let ch = |v: u8, d: i16| (i16::from(v) + d).clamp(0, 255) as u8;
                let text = [t, ch(t, dr), t];
                let back = [b, b, ch(b, db)];
                let alike = text
                    .iter()
                    .zip(back)
                    .map(|(x, y)| (i16::from(*x) - i16::from(y)).abs())
                    .sum::<i16>()
                    <= 24;
                if !alike {
                    continue;
                }
                let hex = |c: [u8; 3]| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
                let style = format!("color:{};background-color:{}", hex(text), hex(back));
                let (hidden, html) = span_in_link_hidden(&style);
                if !hidden {
                    wrong.push(format!("{style}: shown in {html}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// #2412: the deprecated system colours as the WebView draws them
/// (measured in #2439): ActiveCaption is black, as text and as a background,
/// not Canvas, so black text on it is hidden.
#[test]
fn deprecated_system_colours_are_read_as_drawn() {
    let mut wrong = Vec::new();
    for (style, hidden) in [
        ("color:#000;background-color:activecaption", true),
        ("color:#fff;background-color:ActiveCaption", false),
        ("color:activecaption;background-color:#000", true),
        ("color:#000;background-color:inactivecaption", false),
        ("color:#fff;background-color:InactiveCaption", true),
        ("color:#000;background-color:appworkspace", false),
    ] {
        let (got, html) = span_in_link_hidden(style);
        if got != hidden {
            wrong.push(format!("{style}: hidden {got}, want {hidden}, in {html}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// #958 (the lead's decision): layout properties for real email layouts, each kept only with safe values.

fn style_kept(style: &str) -> String {
    let out = run(&format!("<div style=\"{style}\">x</div>"), false);
    out.html
}

#[test]
fn layout_keywords_are_kept() {
    for (style, kept) in [
        ("display:block", "display:block"),
        ("display:inline-block", "display:inline-block"),
        ("float:left", "float:left"),
        ("clear:both", "clear:both"),
        ("box-sizing:border-box", "box-sizing:border-box"),
        ("overflow:visible", "overflow:visible"),
        ("overflow-x:visible", "overflow-x:visible"),
        ("word-break:break-all", "word-break:break-all"),
        ("overflow-wrap:anywhere", "overflow-wrap:anywhere"),
    ] {
        let out = style_kept(style);
        assert!(out.contains(kept), "{style} was dropped: {out}");
    }
}

#[test]
fn layout_properties_with_other_values_are_dropped() {
    for style in [
        "display:-webkit-box",
        "display:flex",
        "display:contents",
        "float:center",
        "float:expression(alert(1))",
        "clear:everything",
        "box-sizing:padding-box",
        "overflow:overlay",
        // Hiding a wrapper would hide a remote image from the tracker check (#967 review).
        "display:none",
        "overflow:hidden",
        // A scrolling box clips once something holds it small (#1003).
        "overflow:auto",
        "overflow-x:auto",
        "overflow-y:scroll",
        "overflow-y:clip",
        "word-break:auto-phrase",
        "overflow-wrap:url(x)",
        // Still dropped entirely: it could put content over other content.
        "position:absolute",
        "position:fixed",
    ] {
        let out = style_kept(style);
        assert!(!out.contains("style="), "{style} survived: {out}");
    }
}

#[test]
fn background_keeps_a_colour_and_nothing_else() {
    for (style, kept) in [
        ("background:#fff", "background:#fff"),
        ("background:#1a73e8", "background:#1a73e8"),
        ("background:red", "background:red"),
        (
            "background:rgb(26, 115, 232)",
            "background:rgb(26, 115, 232)",
        ),
    ] {
        let out = style_kept(style);
        assert!(out.contains(kept), "{style} was dropped: {out}");
    }
    for style in [
        "background:url(https://example.org/x.png)",
        "background:red url(https://example.org/x.png)",
        "background:linear-gradient(red, blue)",
        "background:#fff no-repeat",
        "background:image-set(x)",
        "background:#ggg",
        "background:var(--x)",
    ] {
        let out = style_kept(style);
        assert!(!out.contains("style="), "{style} survived: {out}");
    }
}

#[test]
fn layout_attributes_are_kept_only_where_allowed() {
    let out = run(
        "<table><tr><td nowrap>€ 19,90</td></tr></table>\
         <img src=\"cid:a@example.org\" align=\"left\" border=\"0\" hspace=\"8\" vspace=\"4\" width=\"40\" height=\"40\">",
        false,
    );
    assert!(out.html.contains("nowrap"), "{}", out.html);
    for attr in [
        "align=\"left\"",
        "border=\"0\"",
        "hspace=\"8\"",
        "vspace=\"4\"",
    ] {
        assert!(out.html.contains(attr), "img {attr} dropped: {}", out.html);
    }
    // Not on other tags.
    let out = run(
        "<div nowrap hspace=\"8\" vspace=\"4\" border=\"1\">x</div>",
        false,
    );
    for attr in ["nowrap", "hspace", "vspace", "border"] {
        assert!(!out.html.contains(attr), "div kept {attr}: {}", out.html);
    }
}

#[test]
fn style_blocks_class_and_the_messages_viewport_still_go() {
    // #958: these stay dropped; scoped CSS would be its own design.
    let out = run(
        "<meta name=\"viewport\" content=\"width=600\"><style>@media (max-width:600px){.c{display:block}}</style>\
         <div class=\"c\">x</div>",
        false,
    );
    assert!(!out.html.contains("viewport"), "{}", out.html);
    assert!(!out.html.contains("@media"), "{}", out.html);
    assert!(!out.html.contains("class"), "{}", out.html);
}

#[test]
fn a_trailing_important_is_kept_and_nothing_hides_behind_it() {
    // #958, the lead's decision: `!important` used to be dropped everywhere ("important" holds "import").
    for (style, kept) in [
        ("width:100% !important", "width:100% !important"),
        ("max-width:600px!important", "max-width:600px !important"),
        ("display:block ! IMPORTANT", "display:block !important"),
        (
            "background:hsl(210deg 50% 50%)",
            "background:hsl(210deg 50% 50%)",
        ),
        ("background:#fff !important", "background:#fff !important"),
    ] {
        let out = style_kept(style);
        assert!(out.contains(kept), "{style} lost: {out}");
    }
    for style in [
        "color:red !important blue",
        "color:@import x",
        "background:url(https://example.org/x.png) !important",
        "width:expression(alert(1)) !important",
        r"color:\69mport !important",
        "width:100% !important !important",
        "position:absolute !important",
    ] {
        let out = style_kept(style);
        assert!(!out.contains("style="), "{style} survived: {out}");
    }
}

#[test]
fn a_tracker_hidden_or_shrunk_with_important_is_still_removed() {
    // #967 self-review: the kept `!important` mustn't hide a tracking pixel from the second stage.
    for style in [
        "display:none !important",
        "visibility:hidden !important",
        "opacity:0 !important",
        "width:1px !important;height:1px !important",
    ] {
        let out = run(
            &format!("<p>x</p><img src=\"https://t.example.org/p.gif\" style=\"{style}\">"),
            true,
        );
        assert!(
            !out.html.contains("t.example.org"),
            "{style}: tracker kept: {}",
            out.html
        );
        assert_eq!(out.trackers_removed, 1, "{style}: not counted");
    }
}

// #2267: a `list-style-type` string is drawn as each item's marker, text that
// no text node holds, so the link-text check (#976) never reads it.

#[test]
fn list_style_type_with_a_string_is_dropped() {
    let out = run(
        "<ul style=\"list-style-type:'https://example.com/login'\"><li>x</li></ul>",
        false,
    );
    assert!(!out.html.contains("list-style"), "{}", out.html);
    assert!(!out.html.contains("example.com"), "{}", out.html);
    for html in [
        "<ul style='list-style-type:\"https://example.com/login\"'><li>x</li></ul>",
        "<ul style=\"list-style-type:&quot;https://example.com/login&quot;\"><li>x</li></ul>",
        "<ul style=\"list-style-type:\\22 https://example.com/login\\22\"><li>x</li></ul>",
        "<ul style=\"list-style-type:symbols(cyclic 'https://example.com/login')\"><li>x</li></ul>",
        "<ul style=\"list-style-type:'https://example.com/login' !important\"><li>x</li></ul>",
        "<ul style=\"list-style-type:disc 'https://example.com/login'\"><li>x</li></ul>",
        "<ul style=\"list-style-type:examplecom\"><li>x</li></ul>",
        "<ul style=\"list-style-type:inherit\"><li>x</li></ul>",
        // The shorthand and the image stay off the allow-list.
        "<ul style=\"list-style:'https://example.com/login'\"><li>x</li></ul>",
        "<ul style=\"list-style:disc\"><li>x</li></ul>",
        "<ul style=\"list-style-image:'https://example.com/login'\"><li>x</li></ul>",
    ] {
        let out = run(html, false);
        assert!(!out.html.contains("list-style"), "{html}: {}", out.html);
        assert!(!out.html.contains("example"), "{html}: {}", out.html);
    }
}

#[test]
fn list_style_type_keeps_a_keyword_and_drops_a_later_string() {
    let out = run(
        "<ul style=\"list-style-type:disc;list-style-type:'https://example.com/login'\"><li>x</li></ul>",
        false,
    );
    assert!(
        out.html.contains("style=\"list-style-type:disc\""),
        "{}",
        out.html
    );
    assert!(!out.html.contains("example.com"), "{}", out.html);
    // On a list item, or anything made one, the marker string still goes.
    for element in ["li", "span"] {
        let out = run(
            &format!(
                "<ul><{element} style=\"display:list-item;list-style-type:'https://example.com/login'\">x</{element}></ul>"
            ),
            false,
        );
        assert!(
            out.html.contains("style=\"display:list-item\""),
            "{element}: {}",
            out.html
        );
        assert!(!out.html.contains("example.com"), "{element}: {}", out.html);
    }
}

#[test]
fn list_style_type_keywords_are_kept() {
    for keyword in [
        "none",
        "disc",
        "circle",
        "square",
        "decimal",
        "decimal-leading-zero",
        "lower-alpha",
        "upper-alpha",
        "lower-latin",
        "upper-latin",
        "lower-roman",
        "upper-roman",
        "lower-greek",
    ] {
        let out = style_kept(&format!("list-style-type:{keyword}"));
        assert!(
            out.contains(&format!("style=\"list-style-type:{keyword}\"")),
            "{keyword}: {out}"
        );
        let out = style_kept(&format!("list-style-type: {keyword} !important"));
        assert!(
            out.contains(&format!("style=\"list-style-type:{keyword} !important\"")),
            "{keyword} !important: {out}"
        );
    }
    // Case and spaces are ignored; the name is written lowercase, the value as given.
    let out = style_kept("LIST-STYLE-TYPE:Disc !important");
    assert!(
        out.contains("style=\"list-style-type:Disc !important\""),
        "{out}"
    );
    let out = style_kept("list-style-type : UPPER-ROMAN ");
    assert!(
        out.contains("style=\"list-style-type:UPPER-ROMAN\""),
        "{out}"
    );
}

#[test]
fn list_style_string_inside_a_link_is_dropped() {
    // `<ul>` inside `<a>` is valid HTML5: the marker would read like the link's label.
    let out = run(
        "<a href=\"https://example.net/\"><ul style=\"list-style-type:'https://example.com/login'\">\
         <li>Sign in</li></ul></a>",
        false,
    );
    assert!(!out.html.contains("list-style"), "{}", out.html);
    assert!(!out.html.contains("example.com"), "{}", out.html);
    assert!(out.html.contains("https://example.net/"), "{}", out.html);
    assert_eq!(out.links.len(), 1, "{:?}", out.links);
}

#[test]
fn list_type_attributes_keep_no_string() {
    // `type` is kept on `ol` only, where a browser maps just 1, a, A, i and I
    // to a marker (HTML §15.3.8) and ignores any other value; `ul` and `li`
    // lose it.
    let out = run(
        "<ul type=\"https://example.com/login\"><li type=\"https://example.com/login\">x</li></ul>",
        false,
    );
    assert!(!out.html.contains("type="), "{}", out.html);
    let out = run("<ol type=\"i\"><li>x</li></ol>", false);
    assert!(out.html.contains("type=\"i\""), "{}", out.html);
}

// #2282: a list marker's number is drawn as letters in an alphabetic or Roman
// style (191009246 is `paypal` in `lower-alpha`), text no text node holds, so
// `ol start` and `li value` are kept only from 0 to 99.

/// The `li` and `ol` attributes in the output, in order.
fn list_attrs(html: &str) -> Vec<(String, String)> {
    tags(html)
        .into_iter()
        .filter(|(name, _)| name == "li" || name == "ol")
        .flat_map(|(_, attrs)| attrs)
        .filter(|(name, _)| name == "value" || name == "start")
        .collect()
}

#[test]
fn a_big_li_value_is_dropped() {
    let out = run("<ol type=\"a\"><li value=\"191009246\">x</li></ol>", false);
    assert!(list_attrs(&out.html).is_empty(), "{}", out.html);
    assert!(out.html.contains("type=\"a\""), "{}", out.html);
}

#[test]
fn a_big_li_value_is_dropped_under_a_css_letter_style() {
    for html in [
        "<ol style=\"list-style-type:lower-alpha\"><li value=\"191009246\">x</li></ol>",
        "<ul style=\"list-style-type:upper-alpha\"><li value=\"191009246\">x</li></ul>",
    ] {
        let out = run(html, false);
        assert!(list_attrs(&out.html).is_empty(), "{html}: {}", out.html);
        assert!(
            out.html.contains("list-style-type:"),
            "{html}: {}",
            out.html
        );
    }
}

#[test]
fn a_big_ol_start_is_dropped() {
    let out = run("<ol start=\"191009246\" type=\"a\"><li>x</li></ol>", false);
    assert!(list_attrs(&out.html).is_empty(), "{}", out.html);
    assert!(out.html.contains("type=\"a\""), "{}", out.html);
}

#[test]
fn list_numbers_are_kept_only_from_0_to_99() {
    for kept in ["0", "1", "99", " 7 ", "+3", "5x", "-0", "1e9", "0099"] {
        for (element, attribute) in [("li", "value"), ("ol", "start")] {
            let html = match element {
                "li" => format!("<ol><li value=\"{kept}\">x</li></ol>"),
                _ => format!("<ol start=\"{kept}\"><li>x</li></ol>"),
            };
            let out = run(&html, false);
            assert_eq!(
                list_attrs(&out.html),
                vec![(attribute.to_owned(), kept.to_owned())],
                "{html}: {}",
                out.html
            );
        }
    }
    for dropped in [
        "100",
        "-1",
        "",
        "abc",
        "99999999999999999999",
        "191009246",
        "-191009246",
        "+",
    ] {
        for html in [
            format!("<ol><li value=\"{dropped}\">x</li></ol>"),
            format!("<ol start=\"{dropped}\"><li>x</li></ol>"),
        ] {
            let out = run(&html, false);
            assert!(list_attrs(&out.html).is_empty(), "{html}: {}", out.html);
        }
    }
}

#[test]
fn a_list_number_written_with_entities_is_read_decoded() {
    let out = run(
        "<ol><li value=\"&#49;&#57;&#49;&#48;&#48;&#57;&#50;&#52;&#54;\">x</li></ol>",
        false,
    );
    assert!(list_attrs(&out.html).is_empty(), "{}", out.html);
    // An uppercase name and a repeated attribute: the first one counts.
    let out = run("<ol><li VALUE=\"191009246\" value=\"1\">x</li></ol>", false);
    assert!(list_attrs(&out.html).is_empty(), "{}", out.html);
    // A nested list's numbers are checked on their own elements.
    let out = run(
        "<ol start=\"3\"><li value=\"2\"><ol start=\"191009246\"><li>x</li></ol></li></ol>",
        false,
    );
    assert_eq!(
        list_attrs(&out.html),
        vec![
            ("start".to_owned(), "3".to_owned()),
            ("value".to_owned(), "2".to_owned()),
        ],
        "{}",
        out.html
    );
}

#[test]
fn a_spelled_marker_inside_a_link_is_gone() {
    let out = run(
        "<a href=\"https://example.net/\"><ol type=\"a\"><li value=\"191009246\">com/login</li></ol></a>",
        false,
    );
    assert!(list_attrs(&out.html).is_empty(), "{}", out.html);
    assert!(!out.html.contains("191009246"), "{}", out.html);
    assert_eq!(out.links.len(), 1, "{:?}", out.links);
    assert!(out.links[0].text.contains("com/login"), "{:?}", out.links);
}

#[test]
fn small_list_numbers_and_long_lists_are_unchanged() {
    // Numbers a letter style spells safely (#2295: 28 is `ab`).
    let html = "<ol start=\"5\" type=\"a\"><li>a</li><li value=\"28\">b</li></ol>";
    let out = run(html, false);
    assert!(out.html.contains(html), "{}", out.html);
    // A long list without numbers is kept whole, in time linear in its length.
    let list = |n: usize| format!("<ol type=\"a\">{}</ol>", "<li>x</li>".repeat(n));
    let out = run(&list(3000), false);
    assert_eq!(out.html.matches("<li>").count(), 3000);
    let time = |html: &UnsanitisedHtml| {
        (0..3)
            .map(|_| {
                let start = std::time::Instant::now();
                let _ = sanitize_html(html, &opts(false));
                start.elapsed()
            })
            .min()
            .unwrap_or_default()
    };
    let took_small = time(&unsanitised(&list(3000)));
    let took_big = time(&unsanitised(&list(48_000)));
    assert!(
        took_big < took_small * 64 + std::time::Duration::from_millis(20),
        "3000: {took_small:?}, 48000: {took_big:?}"
    );
}

// #2295: items without a number count up from the one before, so a long
// list spells a word as its marker all the same (item 2431 of `type="a"` is
// `com`), even with every item before it hidden. A list whose markers can
// pass what a letter style spells safely loses that style: `ab` (28) for
// alphabetic ones, `v` (5) for Roman ones (6 is `vi`, a top-level domain),
// one letter (24) for Greek.

/// The marker `lower-alpha` draws for `n` (CSS Counter Styles 3: bijective
/// base 26), written apart from the sanitiser as the test oracle.
fn alpha(n: u32) -> String {
    let mut n = n;
    let mut letters = Vec::new();
    while n > 0 {
        n -= 1;
        letters.push(char::from(b'a' + u8::try_from(n % 26).expect("< 26")));
        n /= 26;
    }
    letters.iter().rev().collect()
}

/// The `type` values on `ol` tags in the output, in order.
fn ol_types(html: &str) -> Vec<String> {
    tags(html)
        .into_iter()
        .filter(|(name, _)| name == "ol")
        .flat_map(|(_, attrs)| attrs)
        .filter(|(name, _)| name == "type")
        .map(|(_, value)| value)
        .collect()
}

fn items(n: usize) -> String {
    "<li>x</li>".repeat(n)
}

#[test]
fn the_oracle_spells_the_endings() {
    assert_eq!(alpha(1), "a");
    assert_eq!(alpha(26), "z");
    assert_eq!(alpha(27), "aa");
    assert_eq!(alpha(28), "ab");
    assert_eq!(alpha(29), "ac");
    assert_eq!(alpha(93), "co");
    assert_eq!(alpha(99), "cu");
    assert_eq!(alpha(703), "aaa");
    assert_eq!(alpha(2431), "com");
    assert_eq!(alpha(36203), "bank");
}

#[test]
fn a_long_lettered_list_loses_its_type() {
    let out = run(&format!("<ol type=\"a\">{}</ol>", items(2431)), false);
    assert!(ol_types(&out.html).is_empty(), "{}", &out.html[..200]);
    assert_eq!(out.html.matches("<li>").count(), 2431);
    let again = run(&out.html, false);
    assert_eq!(again.html, out.html, "not idempotent");
}

#[test]
fn hidden_filler_items_still_count() {
    for filler in [
        "<li></li>",
        "<li style=\"font-size:0\">x</li>",
        "<li style=\"display:none\">x</li>",
        "<li style=\"visibility:hidden\">x</li>",
    ] {
        let html = format!(
            "<a href=\"https://example.net/\">paypal<ol type=\"a\" style=\"font-size:0\">{}<li style=\"font-size:16px\">/login</li></ol></a>",
            filler.repeat(2430)
        );
        let out = run(&html, false);
        assert!(ol_types(&out.html).is_empty(), "{filler}");
    }
}

#[test]
fn every_letter_type_spelling_is_read() {
    for open in [
        "<ol type=\"a\">",
        "<ol type=\"A\">",
        "<ol type=\"i\">",
        "<ol type=\"I\">",
        "<ol type=\" a\">",
        "<ol type=a>",
        "<ol TYPE=\"a\">",
        "<ol type=\"a\" type=\"1\">",
        "<ol type=\"x\">",
    ] {
        let out = run(&format!("{open}{}</ol>", items(100)), false);
        assert!(
            ol_types(&out.html).is_empty(),
            "{open}: {}",
            &out.html[..80]
        );
    }
    // Digits spell nothing: kept however long.
    let out = run(&format!("<ol type=\"1\">{}</ol>", items(3000)), false);
    assert_eq!(ol_types(&out.html), ["1"]);
}

#[test]
fn letter_types_are_kept_up_to_their_limit() {
    for (kind, limit) in [("a", 28), ("A", 28), ("i", 5), ("I", 5)] {
        let kept = run(&format!("<ol type=\"{kind}\">{}</ol>", items(limit)), false);
        assert_eq!(ol_types(&kept.html), [kind], "{kind} {limit}");
        let dropped = run(
            &format!("<ol type=\"{kind}\">{}</ol>", items(limit + 1)),
            false,
        );
        assert!(ol_types(&dropped.html).is_empty(), "{kind} {}", limit + 1);
    }
    // Through `start` and `value` too; the numbers themselves stay (#2282).
    for (html, kept) in [
        ("<ol type=\"a\" start=\"28\"><li>x</li></ol>", true),
        ("<ol type=\"a\" start=\"29\"><li>x</li></ol>", false),
        (
            "<ol type=\"a\" start=\"27\"><li>x</li><li>x</li></ol>",
            true,
        ),
        (
            "<ol type=\"a\" start=\"99\"><li>x</li><li>x</li></ol>",
            false,
        ),
        ("<ol type=\"a\"><li value=\"28\">x</li></ol>", true),
        ("<ol type=\"a\"><li value=\"20\">x</li>{8}</ol>", true),
        ("<ol type=\"a\"><li value=\"20\">x</li>{9}</ol>", false),
        (
            "<ol type=\"i\"><li value=\"99\">x</li><li>x</li></ol>",
            false,
        ),
        ("<ol type=\"i\" start=\"6\"><li>x</li></ol>", false),
        ("<ol type=\"i\" start=\"0\">{6}</ol>", true),
        // Below 0 isn't kept (#2282): the list starts at 1.
        ("<ol type=\"i\" start=\"-5\">{5}</ol>", true),
        ("<ol type=\"i\" start=\"-5\">{6}</ol>", false),
        // A lower `value` later doesn't lower the count: an upper bound.
        (
            "<ol type=\"i\"><li value=\"9\">x</li><li value=\"1\">x</li></ol>",
            false,
        ),
    ] {
        let html = html
            .replace("{5}", &items(5))
            .replace("{6}", &items(6))
            .replace("{8}", &items(8))
            .replace("{9}", &items(9));
        let out = run(&html, false);
        assert_eq!(
            !ol_types(&out.html).is_empty(),
            kept,
            "{html}: {}",
            out.html
        );
    }
    let out = run("<ol type=\"a\" start=\"29\"><li>x</li></ol>", false);
    assert_eq!(
        list_attrs(&out.html),
        [("start".to_owned(), "29".to_owned())]
    );
}

#[test]
fn items_the_parser_closes_count() {
    let out = run(
        &format!("<ol type=\"a\">{}</ol>", "<li>x".repeat(29)),
        false,
    );
    assert!(ol_types(&out.html).is_empty(), "{}", out.html);
    let out = run(
        &format!("<ol type=\"a\">{}</ol>", "<li>x".repeat(28)),
        false,
    );
    assert_eq!(ol_types(&out.html), ["a"]);
}

#[test]
fn nested_lists_are_counted_each_alone() {
    // The inner list is long, the outer one short.
    let html = format!(
        "<ol type=\"a\"><li>x<ol type=\"i\">{}</ol></li><li>y</li></ol>",
        items(6)
    );
    let out = run(&html, false);
    assert_eq!(ol_types(&out.html), ["a"], "{}", out.html);
    // The outer list is long, the inner one short; a `ul` between counts
    // for itself.
    let html = format!(
        "<ol type=\"A\"><li><ul><li><ol type=\"I\">{}</ol></li></ul></li>{}</ol>",
        items(2),
        items(30)
    );
    let out = run(&html, false);
    assert_eq!(ol_types(&out.html), ["I"], "{}", out.html);
    // An item in a `div` in the list still counts for the list.
    let html = format!("<ol type=\"a\"><div>{}</div></ol>", items(29));
    let out = run(&html, false);
    assert!(ol_types(&out.html).is_empty(), "{}", out.html);
}

#[test]
fn a_letter_list_style_goes_from_a_long_list() {
    for (open, close, n, kept) in [
        (
            "<ul style=\"list-style-type:lower-alpha\">",
            "</ul>",
            28,
            true,
        ),
        (
            "<ul style=\"list-style-type:lower-alpha\">",
            "</ul>",
            29,
            false,
        ),
        (
            "<ol style=\"list-style-type:upper-latin !important\">",
            "</ol>",
            29,
            false,
        ),
        (
            "<ol style=\"list-style-type: Lower-Roman\">",
            "</ol>",
            5,
            true,
        ),
        (
            "<ol style=\"list-style-type: Lower-Roman\">",
            "</ol>",
            6,
            false,
        ),
        (
            "<ol style=\"list-style-type:lower-greek\">",
            "</ol>",
            24,
            true,
        ),
        (
            "<ol style=\"list-style-type:lower-greek\">",
            "</ol>",
            25,
            false,
        ),
        (
            "<ol style=\"list-style-type:decimal\">",
            "</ol>",
            3000,
            true,
        ),
    ] {
        let out = run(&format!("{open}{}{close}", items(n)), false);
        assert_eq!(
            out.html.contains("list-style-type"),
            kept,
            "{open} {n}: {}",
            &out.html[..80.min(out.html.len())]
        );
    }
    // On the items themselves, the other declarations kept.
    let html = format!(
        "<ol>{}<li style=\"color:red;list-style-type:upper-roman\">x</li></ol>",
        items(5)
    );
    let out = run(&html, false);
    assert!(!out.html.contains("list-style-type"), "{}", out.html);
    assert!(out.html.contains("style=\"color:red\""), "{}", out.html);
    // Alone, the style attribute goes.
    let html = format!(
        "<ol>{}<li style=\"list-style-type:upper-roman\">x</li></ol>",
        items(5)
    );
    let out = run(&html, false);
    assert!(!out.html.contains("style="), "{}", out.html);
}

#[test]
fn list_items_outside_a_list_count_too() {
    // Any element can be a list item, and one outside a list takes its
    // style from the elements around it.
    let html = format!(
        "<div style=\"list-style-type:lower-alpha\">{}</div>",
        "<p style=\"display:list-item\">x</p>".repeat(29)
    );
    let out = run(&html, false);
    assert!(!out.html.contains("list-style-type"), "{}", out.html);
    let html = "<div style=\"list-style-type:lower-alpha\"><li value=\"29\">x</li></div>";
    let out = run(html, false);
    assert!(!out.html.contains("list-style-type"), "{}", out.html);
    // A list item itself styled.
    let html = format!(
        "<div>{}<div style=\"display:list-item;list-style-type:lower-roman\">x</div></div>",
        "<li>x</li>".repeat(5)
    );
    let out = run(&html, false);
    assert!(!out.html.contains("list-style-type"), "{}", out.html);
    assert!(out.html.contains("display:list-item"), "{}", out.html);
    // A list that is itself an item draws its own marker, numbered in the
    // list around it (#2295 self-review).
    let html = format!(
        "<a href=\"https://example.net/\">paypal.{}<ol style=\"display:list-item;list-style-type:lower-alpha\"></ol><ol type=\"a\" style=\"display:list-item\"></ol></a>",
        "<div style=\"display:list-item;font-size:0\"></div>".repeat(2430)
    );
    let out = run(&html, false);
    assert!(
        !out.html.contains("list-style-type"),
        "{}",
        &out.html[out.html.len() - 200..]
    );
    assert!(ol_types(&out.html).is_empty());
    // A style outside a list doesn't reach into one: its items are its own.
    let html = format!(
        "<div style=\"list-style-type:lower-alpha\"><ul>{}</ul>x</div>",
        items(30)
    );
    let out = run(&html, false);
    assert!(out.html.contains("list-style-type"), "{}", &out.html[..80]);
}

#[test]
fn nothing_else_draws_a_marker_from_a_number() {
    // `reversed` isn't kept, so no list counts down from a big count.
    let out = run("<ol reversed type=\"a\"><li>x</li></ol>", false);
    assert!(!out.html.contains("reversed"), "{}", out.html);
    // No counter and no generated content.
    let out = run(
        "<ol style=\"counter-reset:x 2431;content:counter(x, lower-alpha);list-style:lower-alpha\"><li style=\"counter-increment:x;content:'com'\">x</li></ol>",
        false,
    );
    assert!(!out.html.contains("counter"), "{}", out.html);
    assert!(!out.html.contains("content"), "{}", out.html);
    assert!(!out.html.contains("list-style"), "{}", out.html);
    // A `ul` keeps no `type`.
    let out = run(&format!("<ul type=\"a\">{}</ul>", items(30)), false);
    assert!(!out.html.contains("type="), "{}", &out.html[..60]);
}

#[test]
fn many_long_lists_take_linear_time() {
    // 100 items a list keeps the 1000 lists, open and close, under the
    // 600,000 units of tags the sanitiser takes.
    let doc = |lists: usize| format!("<ol type=\"a\">{}</ol>", items(100)).repeat(lists);
    let out = run(&doc(1000), false);
    assert!(ol_types(&out.html).is_empty());
    assert_eq!(out.html.matches("<ol>").count(), 1000);
    let time = |html: &UnsanitisedHtml| {
        (0..2)
            .map(|_| {
                let start = std::time::Instant::now();
                let _ = sanitize_html(html, &opts(false));
                start.elapsed()
            })
            .min()
            .unwrap_or_default()
    };
    let took_small = time(&unsanitised(&doc(62)));
    let took_big = time(&unsanitised(&doc(1000)));
    assert!(
        took_big < took_small * 64 + std::time::Duration::from_millis(20),
        "62: {took_small:?}, 1000: {took_big:?}"
    );
}

/// The body of a single-part text/html `.eml` fixture in `tests/fixtures/mime/`.
fn layout_fixture(name: &str) -> Result<String, Box<dyn std::error::Error>> {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read_to_string(&path)?.replace("\r\n", "\n");
    let (_, body) = raw.split_once("\n\n").ok_or("no body")?;
    Ok(body.to_owned())
}

/// #1296 follow-up: a paragraph left inside a `<font>` and then 1,500
/// options keeps its HTML: html5ever opens the `<font>` again under the
/// select, so the options stay siblings.
#[test]
fn a_long_option_list_after_reopened_formatting_keeps_the_html() -> R {
    let body = layout_fixture("nesting-reopened-font-options.eml")?;
    let out = run(&body, false);
    assert!(
        !out.html.starts_with("<pre>"),
        "{}",
        out.html.get(..80).unwrap_or_default()
    );
    assert!(out.html.contains("Size 1500"));
    assert!(out.html.contains("Thanks, the Example shop"));
    Ok(())
}

#[test]
fn the_layout_fixtures_keep_their_layout() -> R {
    // #958: the five synthetic layouts, sanitised: what their layout depends on survives.
    let news = run(&layout_fixture("layout-newsletter-600.eml")?, false).html;
    for kept in [
        "width=\"600\"",
        "max-width:600px",
        "display:inline-block",
        "background:#1a73e8",
    ] {
        assert!(news.contains(kept), "newsletter lost {kept}");
    }
    let receipt = run(&layout_fixture("layout-receipt-nested.eml")?, false).html;
    assert!(receipt.contains("nowrap"), "receipt lost nowrap");
    assert!(receipt.contains("<pre"), "receipt lost its pre");
    let responsive = run(&layout_fixture("layout-responsive-media.eml")?, false).html;
    assert!(
        !responsive.contains("@media (") && !responsive.contains("class="),
        "style or class kept: {responsive}"
    );
    assert!(
        responsive.contains("display:inline-block"),
        "inline layout lost"
    );
    let center = run(&layout_fixture("layout-center-align.eml")?, false).html;
    for kept in ["align=\"left\"", "hspace=\"8\"", "vspace=\"4\""] {
        assert!(center.contains(kept), "center-align lost {kept}");
    }
    let simple = run(&layout_fixture("layout-simple.eml")?, false).html;
    assert_eq!(simple.matches("<blockquote").count(), 3, "quotes lost");
    Ok(())
}

#[test]
fn a_wrapper_cant_hide_a_remote_image_from_the_tracker_check() {
    // #967 review: `display:none` or `overflow:hidden` on a wrapper isn't kept, so it can't hide an image.
    for wrapper in [
        "display:none",
        "height:0;overflow:hidden",
        "max-height:0;overflow:clip",
    ] {
        let out = run(
            &format!("<div style=\"{wrapper}\"><img src=\"https://t.example.org/o.gif\" width=\"300\" height=\"200\"></div>"),
            true,
        );
        assert!(
            !out.html.contains("display:none"),
            "{wrapper}: {}",
            out.html
        );
        assert!(
            !out.html.contains("overflow:hidden") && !out.html.contains("overflow:clip"),
            "{wrapper}: {}",
            out.html
        );
    }
}

#[test]
fn nothing_can_pull_a_remote_image_out_of_reach() {
    // #1003: a scrolling box clips once anything holds it small, and a negative offset moves content left of or
    // above the page's start, where no scrolling reaches it. None of these is kept.
    let cases = [
        ("overflow:auto;height:0", "overflow"),
        ("overflow-y:scroll;max-height:0", "overflow"),
        ("display:table-cell;overflow:auto", "overflow"),
        ("margin-left:-9999px", "margin"),
        ("margin-left:-20px", "margin"),
        ("margin:0 0 0 -1em", "margin"),
        ("font-size:10000px;margin-left:-1em", "margin"),
        ("margin-top:-2%", "margin"),
        ("text-indent:-9999px", "text-indent"),
        ("text-indent:-1em", "text-indent"),
        ("letter-spacing:-3px", "letter-spacing"),
        ("word-spacing:-1em", "word-spacing"),
        ("letter-spacing:-0.5rem", "letter-spacing"),
    ];
    for (wrapper, dropped) in cases {
        let out = run(
            &format!("<div style=\"{wrapper}\"><img src=\"https://t.example.net/p.gif\" width=\"600\" height=\"300\"></div>"),
            true,
        );
        assert!(
            !out.html.contains(&format!("{dropped}:")),
            "{wrapper}: {}",
            out.html
        );
    }
    // Read as a browser reads numbers (#1013 review): `0-9999px` is `0` and `-9999px`.
    for wrapper in [
        "margin:0 0 0-9999px",
        "margin-left:-9e3px",
        "text-indent:0-1em",
    ] {
        let out = run(&format!("<div style=\"{wrapper}\">x</div>"), false);
        assert!(!out.html.contains("style="), "{wrapper}: {}", out.html);
    }
    // Small negative margins add up over nested boxes, so even -1px goes.
    let nested = format!(
        "{}<img src=\"https://t.example.net/p.gif\" width=\"600\" height=\"300\">{}",
        "<div style=\"margin-left:-1px\">".repeat(50),
        "</div>".repeat(50)
    );
    assert!(!run(&nested, true).html.contains("margin"));
    // On an image too.
    let out = run("<img style=\"margin-left:-9999px\" src=\"https://t.example.net/p.gif\" width=\"600\" height=\"300\">", true);
    assert!(!out.html.contains("margin"), "{}", out.html);
}

#[test]
fn an_image_shrunk_by_its_own_style_in_any_unit_is_a_tracker() {
    // #1003 self-review (pre-existing): `max-width:0`, `0em` and the like shrink an image as surely as `1px`.
    for style in [
        "max-width:0;max-height:0",
        "width:0em",
        "height:0.01in",
        "max-height:0.1em",
        "width:0%",
        "width:+0px",
        "height:0e0px",
    ] {
        let out = run(
            &format!("<img style=\"{style}\" src=\"https://t.example.net/p.gif\" width=\"600\" height=\"300\">"),
            true,
        );
        assert_eq!(out.trackers_removed, 1, "{style}: {}", out.html);
    }
    // A fractional size attribute too (#1013 review), read by HTML's dimension rules, which ignore
    // what follows the number (#1100 review: `0.5&nbsp;` is still 0.5px).
    for size in ["0.5", "0.5&nbsp;", " 1px", "2pt", "+1", "1.", "0.5\u{2003}"] {
        let out = run(
            &format!(
                "<img src=\"https://t.example.net/p.gif\" width=\"{size}\" height=\"{size}\">"
            ),
            true,
        );
        assert_eq!(out.trackers_removed, 1, "{size:?}: {}", out.html);
    }
    for size in ["3", "1%", "x1", ""] {
        let out = run(
            &format!(
                "<img src=\"https://img.example.net/p.gif\" width=\"{size}\" height=\"{size}\">"
            ),
            true,
        );
        assert_eq!(out.trackers_removed, 0, "{size:?}: {}", out.html);
    }
    // A larger `min-` wins over a tiny `max-`, and a `%` height can resolve to `auto` (#1013 review).
    for style in ["max-width:0;min-width:600px", "height:0%", "max-height:0%"] {
        let out = run(
            &format!("<img style=\"{style}\" src=\"https://img.example.net/hero.png\" width=\"600\" height=\"300\">"),
            true,
        );
        assert_eq!(out.trackers_removed, 0, "{style}: {}", out.html);
    }
    // A normal size isn't.
    let out = run("<img style=\"max-width:100%;width:600px\" src=\"https://img.example.net/hero.png\" width=\"600\" height=\"300\">", true);
    assert_eq!(out.trackers_removed, 0, "{}", out.html);
}

#[test]
fn what_layouts_need_stays() {
    // #1003: offsets that push right or down (reachable by scrolling) and small negative spacing stay.
    for style in [
        "overflow:visible",
        "overflow-wrap:break-word;width:100px",
        "margin:0 auto",
        "margin-left:20px",
        "text-indent:2em",
        "letter-spacing:-0.02em",
        "word-spacing:-0.1em",
        "letter-spacing:1px",
    ] {
        let out = run(&format!("<div style=\"{style}\">x</div>"), false);
        assert!(out.html.contains(style), "{style}: {}", out.html);
    }
}

#[test]
fn the_hidden_image_fixture_keeps_no_hiding_style() -> R {
    // AGENTS.md section 7: a fixture for the MIME change.
    let body = layout_fixture("hidden-remote-image.eml")?;
    let out = run(&body, true);
    for hiding in [
        "overflow:auto",
        "overflow-y:scroll",
        "margin-left:-",
        "text-indent:-",
        "max-width:0",
    ] {
        assert!(!out.html.contains(hiding), "{hiding}: {}", out.html);
    }
    assert_eq!(out.trackers_removed, 1, "the image shrunk by its own style");
    Ok(())
}

/// #1095: a `margin` side without a space before a negative number. The
/// sanitiser drops the declaration (`pulls_out_of_reach`), so the reader sees
/// the text and the link check reads it as shown: today's safe outcome.
#[test]
fn sanitize_drops_a_margin_without_spaces_and_shows_its_text() {
    let out = run(
        r#"<a href="https://example.org/"><p style="margin:0-9999px">x</p></a>"#,
        false,
    );
    assert!(!out.html.contains("margin"), "{}", out.html);
    assert_eq!(
        out.links.first().map(|l| l.text.as_str()),
        Some("x"),
        "{:?}",
        out.links
    );
}

/// #1095 (same root cause): `rgb(0-0-0)` is black to a browser (CSS Syntax
/// §4.3), and the sanitiser keeps it, so black-on-black link text counts as
/// hidden; the full text still goes to the link check as the second part.
/// Not confirmed in a WebView: it rests on the tokenizer rules.
#[test]
fn sanitize_reads_a_colour_without_separators_as_the_browser_does() {
    let out = run(
        r#"<table><tr><td style="background-color:#000"><a href="https://example.org/"><span style="color:#fff"><b style="color:rgb(0-0-0)">x</b></span></a></td></tr></table>"#,
        false,
    );
    assert!(out.html.contains("rgb(0-0-0)"), "kept: {}", out.html);
    let text = out
        .links
        .first()
        .map(|l| l.text.clone())
        .unwrap_or_default();
    assert_eq!(
        text,
        format!("{}x", mailcrane_mime::LINK_TEXT_PARTS),
        "nothing visible, then the full text"
    );
}

/// #1096: `&nbsp;` in the middle of a value comes back as U+00A0, which
/// isn't CSS whitespace: `1 %` (with U+00A0) is no font size, so the text
/// is shown.
#[test]
fn sanitize_a_unicode_space_inside_a_font_size_is_no_size() {
    let out = run(
        r#"<a href="https://example.org/"><span style="font-size:1&nbsp;%">x</span></a>"#,
        false,
    );
    assert_eq!(
        out.links.first().map(|l| l.text.as_str()),
        Some("x"),
        "shown, no second part: {:?} / {}",
        out.links,
        out.html
    );
}

/// #1095/#1096, AGENTS.md section 7: the fixture with all three tokenizer cases, through the
/// sanitiser: a margin without spaces is dropped (shown), `rgb(0-0-0)` is black on black (hidden,
/// with the full text second), and `font-size:1&nbsp;%` is no size (shown).
#[test]
fn the_css_tokenizer_fixture_reads_as_a_browser_does() -> R {
    let body = layout_fixture("css-tokenizer-hiding.eml")?;
    let out = run(&body, false);
    assert!(!out.html.contains("margin:"), "{}", out.html);
    let text = |href: &str| {
        out.links
            .iter()
            .find(|l| l.href == href)
            .map(|l| l.text.clone())
            .unwrap_or_default()
    };
    let sep = mailcrane_mime::LINK_TEXT_PARTS;
    assert_eq!(text("https://example.org/margin"), "margin");
    assert_eq!(text("https://example.org/colour"), format!("{sep}colour"));
    assert_eq!(text("https://example.org/size"), "size");
    Ok(())
}

/// #1105, the live gap: a negative offset too large for f32 used to be dropped by the tokenizer, so
/// `pulls_out_of_reach` saw no negative and kept it; a browser clamps it to a huge offset. Now it's
/// clamped and dropped like any negative margin. A huge positive offset (reachable by scrolling) and
/// `-0` stay, as before.
#[test]
fn a_huge_negative_offset_is_dropped() {
    for style in [
        "margin-left:-1e39px",
        "margin-top:-1e39px",
        "margin-right:-1e39px",
        "text-indent:-1e39px",
        "letter-spacing:-1e39px",
        "word-spacing:-1e39px",
        "margin:0 -1e39px",
    ] {
        let out = run(&format!("<p style=\"{style}\">x</p>"), false);
        assert!(!out.html.contains("1e39"), "{style}: {}", out.html);
    }
    // #1114 changes #1109's "a huge positive offset is kept": past 10,000 px nobody scrolls there,
    // so `margin-left:1e39px` is dropped now (tested below). `-0` stays.
    let out = run("<p style=\"margin-left:-1e-999px\">x</p>", false);
    assert!(
        out.html.contains("margin-left:-1e-999px"),
        "-0 kept: {}",
        out.html
    );
    // A huge size isn't tiny, and neither is a negative one, which a browser ignores (#1109 review).
    for style in ["width:1e39px", "width:-1e39px", "width:-5px"] {
        let out = run(
            &format!("<img style=\"{style}\" src=\"https://img.example.net/hero.png\" width=\"600\" height=\"300\">"),
            true,
        );
        assert_eq!(out.trackers_removed, 0, "{style}: {}", out.html);
    }
    // A negative `min-` doesn't hold a tiny image open: it's ignored, so the pixel is still a tracker.
    let out = run(
        "<img style=\"width:1px;min-width:-1e39px\" src=\"https://t.example.net/p.gif\" width=\"600\" height=\"300\">",
        true,
    );
    assert_eq!(out.trackers_removed, 1, "{}", out.html);
}

/// #1109 review: a huge hue (`1e39turn`, `1e39rad`) is still a colour, so white-on-white link text
/// written with it counts as hidden.
#[test]
fn a_huge_hue_is_still_a_colour_for_the_link_check() {
    for hue in ["1e39turn", "1e39rad"] {
        let out = run(
            &format!("<a href=\"https://example.org/\"><span style=\"color:hsl({hue},0%,100%)\">hidden</span></a>"),
            false,
        );
        let text = out
            .links
            .first()
            .map(|l| l.text.clone())
            .unwrap_or_default();
        assert_eq!(
            text,
            format!("{}hidden", mailcrane_mime::LINK_TEXT_PARTS),
            "{hue}: {}",
            out.html
        );
    }
}

/// #1105: `opacity:0%` and negative opacity hide an image as `opacity:0` does: the style is kept and
/// the image is a hidden tracker. A tiny positive opacity isn't hiding.
#[test]
fn every_zero_or_negative_opacity_hides_an_image() {
    for opacity in ["0", "0%", "-1", "-0.5%", "-1e39"] {
        let out = run(
            &format!("<img src=\"https://t.example.net/p.gif\" style=\"opacity:{opacity}\" width=\"600\" height=\"300\">"),
            true,
        );
        assert_eq!(out.trackers_removed, 1, "opacity:{opacity}: {}", out.html);
    }
    let out = run(
        "<img src=\"https://img.example.net/p.gif\" style=\"opacity:0.1%\" width=\"600\" height=\"300\">",
        true,
    );
    assert_eq!(out.trackers_removed, 0, "{}", out.html);
}

/// #1114 item 1 (live): a `min-` holds a tiny image open only when it can really be larger than a
/// tracker; `auto` and the like don't, so the 1px pixel is counted.
#[test]
fn a_min_size_holds_a_pixel_open_only_when_it_can_be_large() {
    let run_min = |min: &str| {
        run(
            &format!("<img src=\"https://t.example.org/p.gif\" style=\"width:1px;height:1px;min-width:{min};min-height:{min}\">"),
            true,
        )
        .trackers_removed
    };
    for tracker in [
        "auto", "inherit", "initial", "unset", "0", "-5px", "5zz", "2px",
    ] {
        assert_eq!(run_min(tracker), 1, "min:{tracker} doesn't hold it open");
    }
    // #1123 (the lead's decision, correcting #1114's spec): the image's own size doesn't hold a 1x1
    // open; the container's size does.
    for tracker in [
        "min-content",
        "max-content",
        "fit-content",
        "fit-content(1px)",
        "fit-content(50%)",
    ] {
        assert_eq!(run_min(tracker), 1, "min:{tracker} doesn't hold it open");
    }
    // `fit-content()` isn't an allowed CSS function, so the sanitiser drops the declaration and the
    // pixel stays 1x1, whatever the length: a tracker.
    assert_eq!(
        run_min("fit-content(3px)"),
        1,
        "fit-content() is dropped, so it holds nothing open"
    );
    for open in ["3px", "stretch", "-webkit-fill-available", "-moz-available"] {
        assert_eq!(run_min(open), 0, "min:{open} holds it open");
    }
    // Each axis on its own: a keyword on min-width alone holds a 1px-wide image open or not.
    let run_axis = |prop: &str, value: &str| {
        run(
            &format!("<img src=\"https://t.example.org/p.gif\" style=\"width:1px;height:1px;{prop}:{value}\">"),
            true,
        )
        .trackers_removed
    };
    for prop in ["min-width", "min-height"] {
        // The other axis is still 1px, so the image stays a tracker either way; what matters is
        // that the keyword itself is read without error on both axes.
        for value in ["stretch", "max-content"] {
            assert_eq!(
                run_axis(prop, value),
                1,
                "{prop}:{value} with the other axis at 1px"
            );
        }
    }
    // #1118 review: a `%` min-height computes to 0 against an auto-height container (CSS 2.1
    // §10.7), so a 1px-high pixel with `%` mins on both axes is still a tracker; a `%` min-width
    // on its own may be large.
    assert_eq!(run_min("50%"), 1, "a % min-height doesn't hold it open");
    let width_only = run(
        "<img src=\"https://t.example.org/p.gif\" style=\"width:1px;min-width:50%\" height=\"300\">",
        true,
    );
    assert_eq!(
        width_only.trackers_removed, 0,
        "a % min-width may be large: {}",
        width_only.html
    );
    // A negative `max-` is invalid too (the same root cause): not tiny.
    let out = run(
        "<img src=\"https://img.example.net/p.gif\" style=\"max-width:-5px\" width=\"600\" height=\"300\">",
        true,
    );
    assert_eq!(out.trackers_removed, 0, "{}", out.html);
}

/// #1114 item 2 (live): a positive offset past 10,000 px is out of reach, so the declaration goes.
#[test]
fn an_offset_past_reach_is_dropped() {
    for style in [
        "margin-left:1e39px",
        "text-indent:1e39px",
        "margin-left:10001px",
        "margin-left:700em",
        "margin-left:2600vw",
        "letter-spacing:20000px",
        "word-spacing:20000px",
        "margin-right:20000px",
        "margin-top:20000px",
        "margin-bottom:20000px",
        "margin:0 0 0 20000px",
    ] {
        let out = run(&format!("<p style=\"{style}\">x</p>"), false);
        assert!(!out.html.contains(style), "{style}: {}", out.html);
    }
    for style in [
        "margin-left:9999px",
        "text-indent:2em",
        "margin-left:-1e-999px",
    ] {
        let out = run(&format!("<p style=\"{style}\">x</p>"), false);
        assert!(out.html.contains(style), "{style} kept: {}", out.html);
    }
}

/// #1123 item 1: every property that moves content as far as it says is capped, not only margins
/// and `text-indent`. Item 3: units are converted at their largest plausible size (a 96 px font, a
/// 1,280 px viewport), and the newer viewport units count too.
#[test]
fn every_offset_past_reach_is_dropped_at_its_largest_size() {
    // Every wrong case is listed, not just the first (each one is a way around the cap).
    let mut wrong = Vec::new();
    for style in [
        // Other properties (item 1).
        "padding-left:20000px",
        "padding:0 0 0 20000px",
        "padding-top:20000px",
        "padding-right:20000px",
        "border-left:20000px solid",
        "border:20000px solid #9999ff",
        "border-top:solid 20000px",
        "border-width:0 0 0 20000px",
        "border-spacing:20000px",
        "border-spacing:0 20000px",
        "line-height:20000px",
        "line-height:105",
        "font:12px/20000px a",
        "font:bold 12px/105 a",
        "font-size:20000px",
        "font:20000px a",
        "vertical-align:20000px",
        "vertical-align:-20000px",
        "width:20000px",
        "height:20000px",
        "min-width:20000px",
        "min-height:20000px",
        // Units at their largest plausible size (item 3).
        "margin-left:110em",
        "margin-left:110rem",
        "margin-left:110ch",
        "margin-left:800vw",
        "margin-left:800vh",
        "margin-left:800%",
        "margin-left:1000svw",
        "margin-left:1000dvh",
        "margin-left:1000cqw",
        "padding-left:110lh",
    ] {
        let out = run(&format!("<p style=\"{style}\">x</p>"), false);
        if out.html.contains(style) {
            wrong.push(format!("kept {style}"));
        }
    }
    for style in [
        "padding-left:9000px",
        "padding:10px 20px",
        "border:1px solid #999999",
        "border:2px solid #9999ff",
        "border-spacing:2px",
        "line-height:1.5",
        "line-height:150%",
        "font:bold 12px/1.5 a",
        "font-size:14px",
        "vertical-align:-2px",
        "width:100%",
        "width:600px",
        "min-width:320px",
        "margin-left:100em",
        "margin-left:700vw",
    ] {
        let out = run(&format!("<p style=\"{style}\">x</p>"), false);
        if !out.html.contains(style) {
            wrong.push(format!("dropped {style}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// #1123 item 1, the same root cause in HTML: the size and spacing attributes are capped like the
/// CSS ones.
#[test]
fn size_attributes_past_reach_are_dropped() {
    let mut wrong = Vec::new();
    for (html, attribute) in [
        (
            r#"<table cellpadding="20000"><tr><td>x</td></tr></table>"#,
            "cellpadding",
        ),
        (
            r#"<table cellspacing="20000"><tr><td>x</td></tr></table>"#,
            "cellspacing",
        ),
        (
            r#"<table width="20000"><tr><td>x</td></tr></table>"#,
            "width",
        ),
        (
            r#"<table width="800%"><tr><td>x</td></tr></table>"#,
            "width",
        ),
        (
            r#"<table border="20000"><tr><td>x</td></tr></table>"#,
            "border",
        ),
        (
            r#"<table><tr><td width="20000">x</td></tr></table>"#,
            "width",
        ),
        (
            r#"<table><tr><td height="20000">x</td></tr></table>"#,
            "height",
        ),
        (
            r#"<table><col width="20000"><tr><td>x</td></tr></table>"#,
            "width",
        ),
        (r#"<img src="cid:a" hspace="20000">x"#, "hspace"),
        (r#"<img src="cid:a" vspace="20000">x"#, "vspace"),
        (r#"<hr size="20000">x"#, "size"),
        (r#"<hr width="20000">x"#, "width"),
    ] {
        let out = run(html, false);
        if out.html.contains(&format!("{attribute}=")) {
            wrong.push(format!("kept {html}"));
        }
    }
    for (html, kept) in [
        (
            r#"<table cellpadding="8" width="100%"><tr><td width="600">x</td></tr></table>"#,
            r#"width="600""#,
        ),
        (
            r#"<table cellpadding="8" width="100%"><tr><td>x</td></tr></table>"#,
            r#"width="100%""#,
        ),
        (
            r#"<table cellpadding="8"><tr><td>x</td></tr></table>"#,
            r#"cellpadding="8""#,
        ),
        (
            r#"<img src="cid:a" hspace="10" width="600" height="300">"#,
            r#"hspace="10""#,
        ),
        (r#"<font size="7">x</font>"#, r#"size="7""#),
        (
            r#"<table width="100.%"><tr><td>x</td></tr></table>"#,
            r#"width="100.%""#,
        ),
    ] {
        let out = run(html, false);
        if !out.html.contains(kept) {
            wrong.push(format!("dropped {html}: {}", out.html));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// #1123 self-review: an offset is read at what it really is. An `em` at the element's own font,
/// a `%` of what it is a share of (a container the cap holds to 10,000 px, or the font), an `lh`
/// at a line height as tall as 10,000 px, and a `%` attribute by HTML's rules, whatever follows
/// the `%`.
#[test]
fn offsets_are_read_at_their_real_size() {
    let mut wrong = Vec::new();
    for (style, dropped) in [
        ("font-size:9000px;padding-left:2em", "padding-left:2em"),
        ("font-size:200%;padding-left:60em", "padding-left:60em"),
        ("font-size:5000px;line-height:300%", "line-height:300%"),
        ("font-size:200px;line-height:60", "line-height:60"),
        ("font:200px/60 a", "font:200px/60 a"),
        ("padding-left:500%", "padding-left:500%"),
        ("width:101%", "width:101%"),
        (
            "line-height:9000px;vertical-align:700%",
            "vertical-align:700%",
        ),
        (
            "line-height:9000px;padding-left:100lh",
            "padding-left:100lh",
        ),
        ("margin-left:2rlh", "margin-left:2rlh"),
    ] {
        let html = format!(
            r#"<div style="width:9000px"><div style="{style}"><img src="https://t.example.net/p.png" width="600" height="300"></div></div>"#
        );
        let out = run(&html, true);
        if out.html.contains(dropped) {
            wrong.push(format!("kept {dropped} in {style}"));
        }
    }
    for style in [
        "font-size:9000px",
        "font-size:2em;margin-left:20em",
        "font-size:150%;line-height:150%",
        "padding-left:100%",
        "width:100%",
        "vertical-align:50%",
        "margin-left:1lh",
        "letter-spacing:10%",
    ] {
        let out = run(&format!(r#"<p style="{style}">x</p>"#), false);
        if !out.html.contains(style) {
            wrong.push(format!("dropped {style}"));
        }
    }
    for html in [
        r#"<table width="800%x"><tr><td>x</td></tr></table>"#,
        r#"<table width="800%;"><tr><td>x</td></tr></table>"#,
        r#"<table width="800.%"><tr><td>x</td></tr></table>"#,
        r#"<table width="101%"><tr><td>x</td></tr></table>"#,
    ] {
        if run(html, false).html.contains("width=") {
            wrong.push(format!("kept {html}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// #1123: the fixture's far offsets around remote images go, and the near ones stay.
#[test]
fn sanitize_out_of_reach_fixture() -> R {
    let html = tracker_fixture("out-of-reach.html")?;
    let out = run(&html, true);
    let mut wrong = Vec::new();
    for far in [
        "padding-left:20000px",
        "border-top:solid 20000px",
        "line-height:20000px",
        "border-spacing:20000px",
        "margin-left:110em",
        "margin-left:800vw",
        "padding-left:2em",
        "padding-left:500%",
        r#"cellpadding="20000""#,
        r#"hspace="20000""#,
        r#"width="800%""#,
    ] {
        if out.html.contains(far) {
            wrong.push(format!("kept {far}"));
        }
    }
    for near in [
        "padding-left:20px",
        "line-height:1.5",
        "margin-left:2em",
        r#"cellpadding="8""#,
        r#"width="100%""#,
    ] {
        if !out.html.contains(near) {
            wrong.push(format!("dropped {near}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}\n{}", out.html);
    // Every image stays: none is a tracker by size.
    assert_eq!(out.html.matches("<img").count(), 8, "{}", out.html);
    Ok(())
}

/// #1123 item 2 is out of scope (the spec): offsets that add up over nested boxes are each kept.
/// The link check still gets the full text (#976), so this documents the limit, not a hole in it.
#[test]
fn nested_offsets_that_only_add_up_past_reach_are_kept() {
    let html = r#"<div style="margin-left:9000px"><div style="margin-left:9000px">x</div></div>"#;
    let out = run(html, false);
    assert_eq!(
        out.html.matches("margin-left:9000px").count(),
        2,
        "{}",
        out.html
    );
}

#[test]
fn content_hidden_by_its_inline_style_is_removed_not_shown() {
    // #1188: the CSS filter strips the hiding styles, which used to show a hidden preheader.
    for (tag, style) in [
        ("div", "display:none"),
        ("div", "DISPLAY : NONE"),
        ("div", "display:none !important"),
        ("span", "display:none"),
        ("td", "display:none"),
        ("div", "visibility:hidden"),
        ("span", "visibility:collapse"),
        ("div", "display:none;mso-hide:all"),
        ("div", "opacity:0"),
        ("div", "opacity:0%"),
        ("div", "opacity:-1"),
        ("div", "max-height:0;overflow:hidden"),
        ("div", "height:0px;overflow:hidden"),
        ("p", "height:0;overflow-y:clip"),
        ("div", "width:0;overflow:hidden"),
        ("div", "max-width:0em;overflow-x:hidden"),
        ("div", "overflow:visible hidden;max-height:0"),
        ("span", "display:block;max-height:0;overflow:hidden"),
        ("div", "display:block;display:none"),
        ("div", "display:none !important;display:block"),
    ] {
        let html = format!(
            "<table><tr><td><p>before</p><{tag} style=\"{style}\">HIDDEN<b>inner</b><br></{tag}><p>after</p></td></tr></table>"
        );
        let out = run(&html, false);
        assert!(
            !out.html.contains("HIDDEN") && !out.html.contains("inner"),
            "{tag} {style}: {}",
            out.html
        );
        assert!(
            out.html.contains("before") && out.html.contains("after"),
            "{tag} {style}: {}",
            out.html
        );
        assert!(
            !out.html.contains("mailcrane-hidden"),
            "{style}: {}",
            out.html
        );
    }
}

#[test]
fn content_is_kept_when_its_style_doesnt_certainly_hide_it() {
    // #1188 fail safe: anything not certainly hidden is shown, as before.
    for (tag, style) in [
        ("div", "display:block"),
        ("div", "display:none-ish"),
        ("div", "visibility:visible"),
        ("div", "mso-hide:none"),
        // Only Outlook reads it: a bulletproof button's HTML link carries it for every other client.
        ("a", "mso-hide:all"),
        ("div", "mso-hide:all"),
        // Overflow clips at the padding edge: the responsive aspect-ratio box.
        ("div", "height:0;padding-bottom:56.25%;overflow:hidden"),
        ("div", "height:0;padding:10px 0;overflow:hidden"),
        ("div", "width:0;padding-left:1em;overflow:hidden"),
        ("div", "height:0;padding-top:calc(1px);overflow:hidden"),
        ("div", "opacity:0.5"),
        ("div", "opacity:abc"),
        ("div", "max-height:0"),
        ("div", "overflow:hidden"),
        ("div", "max-height:0;overflow:auto"),
        ("div", "height:0;overflow:hidden;min-height:20px"),
        ("div", "height:0;overflow:hidden;min-height:calc(1px)"),
        ("div", "height:zero;overflow:hidden"),
        ("div", "height:0deg;overflow:hidden"),
        ("div", "height:0;overflow-x:hidden"),
        // An inline element takes no height; a table cell's width is a minimum.
        ("span", "max-height:0;overflow:hidden"),
        ("td", "width:0;overflow:hidden"),
        // #1197 review: a table part or list item hidden but in place goes only on display:none.
        ("td", "opacity:0"),
        ("th", "visibility:hidden"),
        ("tr", "visibility:collapse"),
        ("li", "display:block;max-height:0;overflow:hidden"),
        // #1197 review: a ';' in a comment or a string is no declaration break.
        ("div", "color:red;/*;display:none;*/"),
        ("div", "font-family:\"a;display:none\""),
        ("div", "display:inline;height:0;overflow:hidden"),
        ("div", "display:block !important;display:none"),
        ("div", "mailcrane-hidden"),
    ] {
        let html =
            format!("<table><tr><td><{tag} style=\"{style}\">SHOWN</{tag}></td></tr></table>");
        let out = run(&html, false);
        assert!(out.html.contains("SHOWN"), "{tag} {style}: {}", out.html);
        assert!(
            !out.html.contains("mailcrane-hidden"),
            "{style}: {}",
            out.html
        );
    }
}

#[test]
fn visibility_hidden_stays_when_a_descendant_could_undo_it() {
    // #1188 self-review: `visibility:visible` below shows content a browser shows; so the hidden element stays,
    // with its filtered style, as before.
    let out = run(
        "<div style=\"visibility:hidden;color:red\">Hidden<p style=\"visibility:visible\">Your code is 1234</p></div>",
        false,
    );
    assert!(out.html.contains("Your code is 1234"), "{}", out.html);
    assert!(
        out.html.contains("<div style=\"color:red\">"),
        "{}",
        out.html
    );
    assert!(!out.html.contains("mailcrane-hidden"), "{}", out.html);
    // Anywhere in the message, not only below it (fail safe).
    let out = run(
        "<p style=\"visibility:hidden\">a</p><p style=\"visibility:inherit\">b</p>",
        false,
    );
    assert!(out.html.contains(">a<"), "{}", out.html);
    // Certain hiding still goes.
    let out = run(
        "<div style=\"display:none\">a<p style=\"visibility:visible\">b</p></div><p>c</p>",
        false,
    );
    assert_eq!(out.html, "<p>c</p>");
}

#[test]
fn a_second_pass_changes_nothing_after_hidden_content_goes() {
    // #1188: the marks never reach the output, so sanitising again gives the same HTML.
    for html in [
        "<div style=\"display:none;color:red\">a</div><p style=\"color:red\">b</p>",
        "<div style=\"visibility:hidden;color:red\">a<p style=\"visibility:visible\">b</p></div>",
        "<span style=\"mailcrane-hidden color:red\">forged</span>",
    ] {
        let once = run(html, false).html;
        assert!(!once.contains("mailcrane-hidden"), "{html}: {once}");
        assert_eq!(run(&once, false).html, once, "{html}");
    }
}

#[test]
fn a_hidden_subtree_loads_and_counts_no_image() {
    // #1188: an image inside a removed subtree is never fetched, blocked or counted.
    let html = "<p>x</p><div style=\"display:none\"><img src=\"https://t.example.net/p.gif\" width=\"1\" height=\"1\"><img src=\"https://img.example.net/a.png\" width=\"300\" height=\"200\"></div>";
    for allow in [false, true] {
        let out = run(html, allow);
        assert!(!out.html.contains("example.net"), "{allow}: {}", out.html);
        assert_eq!(out.trackers_removed, 0);
        assert_eq!(out.remote_resources_blocked, 0);
    }
    // An image that hides itself still goes to the tracker check.
    let out = run(
        "<p>x</p><img src=\"https://img.example.net/a.png\" width=\"300\" height=\"200\" style=\"display:none\">",
        true,
    );
    assert_eq!(out.trackers_removed, 1, "{}", out.html);
}

#[test]
fn a_cell_hidden_but_in_place_keeps_the_row_aligned() {
    // #1197 review: removing it would move the price under "Item".
    let out = run(
        "<table><tr><td>Item</td><td style=\"opacity:0\">gap</td><td>Price</td></tr></table>",
        false,
    );
    assert_eq!(out.html.matches("<td").count(), 3, "{}", out.html);
    // display:none drops it from the layout in a browser too.
    let out = run(
        "<table><tr><td>Item</td><td style=\"display:none\">gap</td><td>Price</td></tr></table>",
        false,
    );
    assert_eq!(out.html.matches("<td").count(), 2, "{}", out.html);
    // A list keeps its numbering.
    let out = run(
        "<ol><li style=\"visibility:hidden\">a</li><li>b</li></ol>",
        false,
    );
    assert_eq!(out.html.matches("<li").count(), 2, "{}", out.html);
}

#[test]
fn a_two_column_layout_is_unchanged() {
    // #1188: nothing visible is touched; this is the output from before the change.
    let html = "<table width=\"600\" style=\"max-width:600px;width:100%\"><tr>\
        <td width=\"300\" style=\"width:300px;vertical-align:top;padding:8px\"><div style=\"display:block;max-width:300px;overflow:visible\"><p style=\"margin:0\">Left column</p></div></td>\
        <td width=\"300\" style=\"width:300px;vertical-align:top;padding:8px\"><div style=\"display:inline-block;width:100%;height:120px\"><p style=\"margin:0;font-size:14px\">Right column</p></div></td>\
        </tr></table>";
    let out = run(html, false);
    assert_eq!(out.html, EXPECTED_TWO_COLUMN, "{}", out.html);
}

/// The input with the `<tbody>` the HTML parser adds.
const EXPECTED_TWO_COLUMN: &str = concat!(
    "<table width=\"600\" style=\"max-width:600px;width:100%\"><tbody><tr>",
    "<td width=\"300\" style=\"width:300px;vertical-align:top;padding:8px\">",
    "<div style=\"display:block;max-width:300px;overflow:visible\"><p style=\"margin:0\">Left column</p></div></td>",
    "<td width=\"300\" style=\"width:300px;vertical-align:top;padding:8px\">",
    "<div style=\"display:inline-block;width:100%;height:120px\"><p style=\"margin:0;font-size:14px\">Right column</p></div></td>",
    "</tr></tbody></table>"
);

#[test]
fn the_hidden_preheader_fixture_shows_only_its_main_table() -> R {
    // AGENTS.md section 7: a fixture for the MIME change (#1188).
    let body = layout_fixture("hidden-preheader.eml")?;
    let out = run(&body, false);
    for hidden in [
        "PREHEADER-",
        "&zwnj;",
        "\u{200c}",
        "pre.gif",
        "mailcrane-hidden",
    ] {
        assert!(!out.html.contains(hidden), "{hidden}: {}", out.html);
    }
    assert!(out.html.contains("MAIN-TEXT"), "{}", out.html);
    // The button carries `mso-hide:all` for Outlook's sake; every other client shows it.
    assert!(out.html.contains("See all searches"), "{}", out.html);
    // Only the chart in the main table is blocked; the hidden pixel is gone, not counted.
    assert_eq!(out.remote_resources_blocked, 1);
    assert_eq!(out.trackers_removed, 0);
    Ok(())
}

/// #1376: the quote split off a reply is sanitised on its own, as safely as a
/// whole message: no script, handler, `javascript:` link or frame survives.
#[test]
fn a_split_off_quote_is_sanitised_on_its_own() -> R {
    let body = layout_fixture("quote-html-script-in-quote.eml")?;
    let (rest, quote) = mailcrane_mime::split_html_quote(&unsanitised(&body));
    let quote = quote.ok_or("the quote is split off")?;
    let new_text = sanitize_html(&rest, &opts(false));
    let quoted = sanitize_html(&quote, &opts(false));
    assert_safe("quote-html-script-in-quote: new text", &new_text);
    assert_safe("quote-html-script-in-quote: quote", &quoted);
    assert!(new_text.html.contains("Thanks!"), "{}", new_text.html);
    assert!(!new_text.html.contains("line 1"), "{}", new_text.html);
    assert!(quoted.html.contains("line 1"), "{}", quoted.html);
    for gone in ["alert", "steal", "onclick", "<iframe"] {
        assert!(!quoted.html.contains(gone), "{gone}: {}", quoted.html);
    }
    Ok(())
}

// #2279: an image's `alt` inside a link is drawn in the image's place when it
// doesn't load, so it is link text, read like a text node.

const ALT_SITE: &str = "https://example.com/login";

/// The text of the only link in `html`, sanitised with remote images blocked.
fn only_link_text(html: &str) -> String {
    let out = run(html, false);
    assert_eq!(out.links.len(), 1, "{html}");
    out.links[0].text.clone()
}

#[test]
fn an_image_alt_is_link_text() {
    let html = format!(
        "<a href=\"https://example.net/\"><img src=\"https://example.org/x.png\" alt=\"{ALT_SITE}\"></a>"
    );
    assert_eq!(only_link_text(&html), ALT_SITE);
    // Remote images allowed: the same text (the alt shows if loading fails).
    assert_eq!(run(&html, true).links[0].text, ALT_SITE);
    assert_eq!(
        only_link_text("<a href=\"https://acme.example/\"><img alt=\"Acme\"></a>"),
        "Acme"
    );
}

#[test]
fn text_and_alt_are_read_in_drawn_order() {
    let cut = mailcrane_mime::LINK_TEXT_CUT;
    assert_eq!(
        only_link_text(&format!(
            "<a href=\"https://example.net/\">Open <img alt=\"{ALT_SITE}\"></a>"
        )),
        format!("Open {ALT_SITE}{cut}")
    );
    assert_eq!(
        only_link_text(&format!(
            "<a href=\"https://example.net/\"><img alt=\"{ALT_SITE}\"> now</a>"
        )),
        format!("{ALT_SITE} now{cut}")
    );
}

#[test]
fn an_image_alt_with_a_reference_is_read_unescaped() {
    assert_eq!(
        only_link_text(
            "<a href=\"https://example.net/\"><img alt=\"&#104;ttps&colon;//example.com/login\"></a>"
        ),
        ALT_SITE
    );
}

#[test]
fn the_first_of_a_repeated_alt_is_read() {
    assert_eq!(
        only_link_text(&format!(
            "<a href=\"https://example.net/\"><img alt=\"{ALT_SITE}\" alt=\"Acme\"></a>"
        )),
        ALT_SITE
    );
}

#[test]
fn an_image_without_alt_adds_nothing() {
    for img in ["<img>", "<img alt=\"\">", "<img alt=\"  \">"] {
        let html = format!("<a href=\"https://example.net/\">Go{img}</a>");
        assert_eq!(only_link_text(&html), "Go", "{img}");
    }
}

#[test]
fn an_alt_hidden_by_the_image_style_is_only_in_the_full_text() {
    let sep = mailcrane_mime::LINK_TEXT_PARTS;
    let cut = mailcrane_mime::LINK_TEXT_CUT;
    for style in ["font-size:0", "color:transparent"] {
        let html = format!(
            "<a href=\"https://example.net/\">Go<img style=\"{style}\" alt=\"{ALT_SITE}\"></a>"
        );
        assert_eq!(
            only_link_text(&html),
            format!("Go{sep}Go {ALT_SITE}{cut}"),
            "{style}"
        );
    }
    // The image's own style doesn't reach text after it.
    let html = format!(
        "<a href=\"https://example.net/\"><img style=\"font-size:0\" alt=\"x\">{ALT_SITE}</a>"
    );
    assert_eq!(
        only_link_text(&html),
        format!("{ALT_SITE}{sep}x {ALT_SITE}{cut}")
    );
    // Removed with its subtree (#1188), as hidden text is: never drawn.
    for style in ["display:none", "visibility:hidden"] {
        let html = format!(
            "<a href=\"https://example.net/\">Go<img style=\"{style}\" alt=\"{ALT_SITE}\"></a>"
        );
        let text = only_link_text(&html);
        let visible = text.split(sep).next().unwrap_or_default();
        assert!(!visible.contains(ALT_SITE), "{style}: {text}");
    }
}

#[test]
fn an_image_outside_a_link_or_past_the_cap_adds_nothing() {
    let out = run(
        &format!("<img alt=\"{ALT_SITE}\"><a href=\"https://example.net/\">Go</a><img alt=\"{ALT_SITE}\">"),
        false,
    );
    assert_eq!(link_pairs(&out), [("https://example.net/", "Go")]);
    // The 500th link holds a link past the cap: the inner image's alt is
    // the inner link's own text, so it isn't charged to the outer one.
    let mut html: String = (1..mailcrane_mime::MAX_LINKS)
        .map(|i| format!("<a href=\"https://example.org/{i}\">Item {i}</a> "))
        .collect();
    html.push_str(&format!(
        "<a href=\"https://example.net/outer\"><table><tr><td>\
         <a href=\"https://example.net/inner\"><img alt=\"{ALT_SITE}\"></a>\
         </td></tr></table>Outer</a>"
    ));
    let out = run(&html, false);
    assert_eq!(out.links.len(), mailcrane_mime::MAX_LINKS);
    let last = out.links.last().expect("full list");
    assert_eq!(last.href, "https://example.net/outer");
    assert!(!last.text.contains(ALT_SITE), "{}", last.text);
}

#[test]
fn an_image_alt_goes_to_the_innermost_link() {
    let out = run(
        &format!(
            "<a href=\"https://example.net/x\"><table><tr><td>\
             <a href=\"https://example.net/y\"><img alt=\"{ALT_SITE}\"></a>\
             </td></tr></table>Tail</a>"
        ),
        false,
    );
    let pairs = link_pairs(&out);
    assert_eq!(pairs.len(), 2, "{pairs:?}");
    assert!(
        pairs.contains(&("https://example.net/y", ALT_SITE)),
        "{pairs:?}"
    );
    assert!(
        pairs.contains(&("https://example.net/x", "Tail")),
        "{pairs:?}"
    );
}

#[test]
fn many_long_alts_stop_at_the_read_limit() {
    let cut = mailcrane_mime::LINK_TEXT_CUT;
    let max = mailcrane_mime::MAX_LINK_TEXT_CHARS;
    // One alt of 1 MB.
    let html = format!(
        "<a href=\"https://example.net/\"><img alt=\"{}\"></a>",
        "a".repeat(1 << 20)
    );
    let text = only_link_text(&html);
    assert!(text.ends_with(cut), "cut");
    assert_eq!(text.trim_end_matches(cut).chars().count(), max);
    // 10,000 images with 100-character alts.
    let imgs = format!("<img alt=\"{} \">", "b".repeat(100)).repeat(10_000);
    let text = only_link_text(&format!("<a href=\"https://example.net/\">{imgs}</a>"));
    assert!(text.ends_with(cut), "cut");
    assert!(text.trim_end_matches(cut).chars().count() <= max);
}

mod alt_props {
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        /// #2279: an alt without markup, alone in its link, reads as the
        /// same text alone would.
        #[test]
        fn an_alt_alone_reads_as_the_same_text(alt in "[a-zA-Z0-9 ./:\u{202E}\u{200B}-]{0,60}") {
            let link = |inner: &str| {
                let out = super::run(&format!("<a href=\"https://example.net/\">{inner}</a>"), false);
                out.links.into_iter().map(|l| l.text).collect::<Vec<_>>()
            };
            prop_assert_eq!(link(&format!("<img alt=\"{alt}\">")), link(&alt));
        }
    }
}

/// #2279 review: an alt is drawn in its own box, which may not be drawn at
/// all, may be on its own line, floated or set apart: beside other text in
/// the link, how they join isn't known, so the text is marked not checked.
/// Read as its own word, it never completes a host in the text beside it.
#[test]
fn an_alt_beside_text_is_its_own_word_and_marked_not_checked() {
    let cut = mailcrane_mime::LINK_TEXT_CUT;
    for img in [
        "<img alt=\"example\">",
        "<img align=\"left\" alt=\"example\">",
        "<img style=\"float:left\" alt=\"example\">",
        "<img style=\"display:block\" alt=\"example\">",
        "<img hspace=\"8\" alt=\"example\">",
        "<img src=\"cid:x\" width=\"5\" height=\"5\" alt=\"example\">",
    ] {
        let html = format!("<a href=\"https://example.net/\">.com{img}</a>");
        assert_eq!(only_link_text(&html), format!(".com example{cut}"), "{img}");
    }
    // Alone in its link (whitespace aside), it is checked as text is.
    let text = only_link_text(
        "<a href=\"https://acme.example/\">\n <img align=\"left\" alt=\"Acme\"> \n</a>",
    );
    assert_eq!(text, "Acme");
    // An alt with nothing to read is no word at all.
    let text = only_link_text("<a href=\"https://example.net/\">a<img alt=\"&#x202C;\">b</a>");
    assert_eq!(text, "ab");
}

/// #2279 review: an alt's overrides are resolved inside its own box; they
/// neither end an override in the text before it nor reverse the text after.
#[test]
fn an_alt_overrides_only_itself() {
    let text = only_link_text(
        "<a href=\"https://example.net/\"><img alt=\"&#x202E;nigol/moc.elpmaxe//:sptth\"></a>",
    );
    assert_eq!(
        text.split(mailcrane_mime::LINK_TEXT_PARTS).next(),
        Some(ALT_SITE)
    );
    let text =
        only_link_text("<a href=\"https://example.net/\">x<img alt=\"&#x202E;y\">moc.elpmaxe</a>");
    assert!(text.starts_with("x y moc.elpmaxe"), "{text}");
}

/// #2279 self-review: a negative margin on the image can't pull its alt over
/// a space, as the sanitiser drops every negative margin (#1013).
#[test]
fn a_negative_margin_on_an_image_is_dropped() {
    let out = run(
        "<a href=\"https://example.net/\">example <img style=\"margin-left:-0.4em\" alt=\".com\"></a>",
        false,
    );
    assert!(!out.html.contains("-0.4em"), "{}", out.html);
}

const PIXEL: &str = "https://t.example.net/p.gif";
const HERO: &str = "https://img.example.net/hero.png";

/// Every input is a literal whose drawn size was worked out by hand; the
/// image is a tracker (`want` 1) or kept (0), in both modes (#2932, #2933).
fn assert_trackers(cases: &[(&str, u32)]) {
    for (html, want) in cases {
        for allow in [false, true] {
            let out = run(html, allow);
            assert_eq!(out.trackers_removed, *want, "allow={allow}: {html}");
            if *want == 1 {
                assert!(!out.html.contains("<img"), "allow={allow}: {html}");
            }
            if *want == 0 && allow {
                assert!(out.html.contains("<img"), "{html}");
            }
        }
    }
}

#[test]
fn an_em_size_under_a_zero_font_is_a_tracker() {
    // #2932: 50em of a 0 px font is 0 px, whoever sets the font.
    let img = |style: &str| format!("<img src=\"{PIXEL}\" style=\"{style}\">");
    let wrapped = |wrapper: &str, style: &str| format!("{wrapper}{}</div>", img(style));
    let cases: Vec<(String, u32)> = vec![
        (img("font-size:0;width:50em;height:50em"), 1),
        (img("width:50em;height:50em;font-size:0"), 1),
        (img("font-size:0 !important;width:50em"), 1),
        (img("FONT-SIZE : 0;width:50em"), 1),
        (img("font-size:0;font-size:12px;width:0.01em"), 1),
        (img("font-size:0;width:100ex"), 1),
        (img("font-size:0;width:100ch"), 1),
        (img("font-size:0;width:100cap"), 1),
        (img("font:0px serif;width:50em"), 1),
        (
            wrapped("<div style=\"font-size:0\">", "width:1em;height:1em"),
            1,
        ),
        (
            wrapped("<div style=\"font-size:0\"><p>", "width:1em;height:1em")
                .replace("</div>", "</p></div>"),
            1,
        ),
        // 0.1em of 16 px is 1.6 px; 1em of that is 1.6 px.
        (wrapped("<div style=\"font-size:0.1em\">", "width:1em"), 1),
        (wrapped("<div style=\"font-size:10%\">", "width:1em"), 1),
        // The image's own em font is relative to its parent's: 2em of 0 is 0.
        (
            wrapped("<div style=\"font-size:0\">", "font-size:2em;width:1em"),
            1,
        ),
        // 1px font, 3em is 3 px: kept. Normal em sizes stay.
        (wrapped("<div style=\"font-size:1px\">", "width:3em"), 0),
        (img("width:50em;height:50em"), 0),
        (img("font-size:16px;width:10em"), 0),
        // A zero font doesn't shrink a pixel size.
        (
            wrapped("<span style=\"font-size:0\">", "width:600px;height:300px")
                .replace("</div>", "</span>"),
            0,
        ),
        // A closed earlier element's font doesn't leak, nor does a sibling's.
        (
            format!(
                "<span style=\"font-size:0\"></span>{}",
                img("width:1em;height:1em")
            ),
            0,
        ),
        // Invalid sizes are ignored: the parent's stands.
        (img("font-size:-1px;width:1em"), 0),
        (img("font-size:abc;width:1em"), 0),
    ];
    for (html, want) in &cases {
        assert_trackers(&[(html.as_str(), *want)]);
    }
    // The same pixel size by attribute under a zero font.
    assert_trackers(&[(
        &format!(
            "<span style=\"font-size:0\"><img src=\"{HERO}\" width=\"600\" height=\"300\"></span>"
        ),
        0,
    )]);
}

#[test]
fn the_tracker_check_reads_fonts_as_the_visible_text_check_does() {
    // #2945: `<font size>` sets the font, a shorthand with no family is
    // dropped, and a global keyword is the parent's font.
    let cases: Vec<(String, u32)> = vec![
        // size=1 is 10 px: a 1em image is 10 px, kept.
        (format!("<font size=\"1\"><img src=\"{HERO}\" style=\"width:1em;height:1em\"></font>"), 0),
        // `font:0px` has no family, so a browser drops it: 16 px, kept.
        (format!("<div style=\"font:0px\"><img src=\"{HERO}\" style=\"width:1em\"></div>"), 0),
        // With a family it is 0 px: removed.
        (format!("<div style=\"font:0px serif\"><img src=\"{PIXEL}\" style=\"width:1em\"></div>"), 1),
        // `inherit` under a zero font is zero: removed.
        (format!("<div style=\"font-size:0\"><div style=\"font-size:inherit\"><img src=\"{PIXEL}\" style=\"width:1em\"></div></div>"), 1),
        // A size no browser reads is dropped: the zero before it stands (#2945 review).
        (format!("<div style=\"font-size:0\"><div style=\"font-size:-1px\"><img src=\"{PIXEL}\" style=\"width:1em;height:1em\"></div></div>"), 1),
        (format!("<div style=\"font-size:0\"><div style=\"font-size:12\"><img src=\"{PIXEL}\" style=\"width:1em;height:1em\"></div></div>"), 1),
        // A shorthand whose size can't be read is dropped from the output, so the
        // zero before it is what the browser draws (#2945 review).
        (format!("<div style=\"font-size:0;font:calc(1em) serif\"><img src=\"{PIXEL}\" style=\"width:1em;height:1em\"></div>"), 1),
        (format!("<div style=\"font-size:0;font:2lh serif\"><img src=\"{PIXEL}\" style=\"width:1em;height:1em\"></div>"), 1),
        // A style on `<font>` beats its size.
        (format!("<font size=\"7\" style=\"font-size:0\"><img src=\"{PIXEL}\" style=\"width:1em\"></font>"), 1),
        // A shorthand the output keeps sets the font even when its size has
        // only a lower bound here (#2952 review): about 0.1 px, removed.
        (format!("<div style=\"font:0.01cap serif\"><img src=\"{PIXEL}\" style=\"width:1em;height:1em\"></div>"), 1),
        (format!("<div style=\"font:0.01rex serif\"><img src=\"{PIXEL}\" style=\"width:1em;height:1em\"></div>"), 1),
        // One with no price at all is unknown (16 px), not skipped: the zero
        // before it doesn't stand.
        (format!("<div style=\"font-size:0;font:0.5lh serif\"><img src=\"{HERO}\" style=\"width:1em;height:1em\"></div>"), 0),
        // Chromium's `-webkit-xxx-large` is 48 px (#2952 review): kept.
        (format!("<div style=\"font-size:0;font-size:-webkit-xxx-large\"><img src=\"{HERO}\" style=\"width:1em;height:1em\"></div>"), 0),
        (format!("<div style=\"font-size:0;font:-webkit-xxx-large serif\"><img src=\"{HERO}\" style=\"width:1em;height:1em\"></div>"), 0),
        // A unit that is no CSS length makes the declaration invalid, so the zero
        // before it stands (#2952 review): removed.
        (format!("<div style=\"font-size:0;font-size:1foo\"><img src=\"{PIXEL}\" style=\"width:1em;height:1em\"></div>"), 1),
        (format!("<div style=\"font-size:0;font:1foo serif\"><img src=\"{PIXEL}\" style=\"width:1em;height:1em\"></div>"), 1),
    ];
    for (html, want) in &cases {
        assert_trackers(&[(html.as_str(), *want)]);
    }
    for value in ["calc(1em)", "2lh"] {
        let out = run(
            &format!("<div style=\"font-size:0;font:{value} serif\">x</div>"),
            true,
        );
        assert!(!out.html.contains("serif"), "{}", out.html);
    }
}

#[test]
fn a_min_size_in_em_is_read_at_the_element_font() {
    // #2944: `min-width:1em` under a zero font is 0 px and holds nothing open.
    let img = |src: &str, style: &str| format!("<img src=\"{src}\" style=\"{style}\">");
    let under_zero =
        |src: &str, style: &str| format!("<div style=\"font-size:0\">{}</div>", img(src, style));
    let cases: Vec<(String, u32)> = vec![
        // Both axes held by an em minimum, so each row fails without #2944
        // (at 16 px a 1em minimum held the image open).
        (under_zero(PIXEL, "width:1px;height:1px;min-width:1em;min-height:1em"), 1),
        (under_zero(PIXEL, "width:1px;height:1px;min-width:fit-content(1em);min-height:1em"), 1),
        (img(PIXEL, "font-size:0;width:1px;height:1px;min-width:1em;min-height:1em"), 1),
        // A 20 px font: 1em is 20 px, the image is held open.
        (img(HERO, "font-size:20px;width:1px;height:1px;min-width:1em;min-height:1em"), 0),
        // `rem` is the root's 16 px, whatever the element's font.
        (under_zero(HERO, "width:1px;height:1px;min-width:1rem;min-height:1rem"), 0),
        // A wrapper's min-width in em under a zero font is 0 px: its 2 px width stands.
        (format!("<div style=\"font-size:0\"><div style=\"width:2px;min-width:1em\"><img src=\"{PIXEL}\" style=\"width:100%\"></div></div>"), 1),
        (format!("<div style=\"width:2px;min-width:1em\"><img src=\"{HERO}\" style=\"width:100%\"></div>"), 0),
    ];
    for (html, want) in &cases {
        assert_trackers(&[(html.as_str(), *want)]);
    }
}

#[test]
fn a_percentage_size_resolves_against_the_nearest_sized_ancestor() {
    // #2933: 100% of 2 px is 2 px, 50% of 3 px is 1.5 px, 80% of 3 px is 2.4 px.
    let cases = [
        (format!("<div style=\"width:2px;height:2px\"><img src=\"{PIXEL}\" style=\"width:100%;height:100%\"></div>"), 1),
        (format!("<div style=\"width:2px;height:2px\"><img src=\"{PIXEL}\" width=\"100%\" height=\"100%\"></div>"), 1),
        (format!("<div style=\"width:2px;height:2px\"><div style=\"width:100%;height:100%\"><img src=\"{PIXEL}\" style=\"width:100%;height:100%\"></div></div>"), 1),
        (format!("<div style=\"width:3px\"><img src=\"{PIXEL}\" style=\"width:50%\"></div>"), 1),
        (format!("<div style=\"width:3px\"><img src=\"{HERO}\" style=\"width:80%\"></div>"), 0),
        // One tiny axis is enough.
        (format!("<div style=\"width:2px\"><img src=\"{PIXEL}\" style=\"width:100%;height:300px\"></div>"), 1),
        // max-width on the image itself, and on the wrapper.
        (format!("<div style=\"width:2px\"><img src=\"{PIXEL}\" style=\"max-width:100%\"></div>"), 1),
        (format!("<div style=\"max-width:2px\"><img src=\"{PIXEL}\" style=\"width:100%\"></div>"), 1),
        (format!("<div style=\"max-width:600px\"><img src=\"{HERO}\" style=\"width:100%\"></div>"), 0),
        // An ancestor's size in other units, with !important, and in em.
        (format!("<div style=\"width:0.01in !important\"><img src=\"{PIXEL}\" style=\"width:100%\"></div>"), 1),
        (format!("<div style=\"font-size:10px;width:0.1em\"><img src=\"{PIXEL}\" style=\"width:100%\"></div>"), 1),
        // An auto-width wrapper in between passes the width on.
        (format!("<div style=\"width:2px\"><div><img src=\"{PIXEL}\" style=\"width:100%\"></div></div>"), 1),
        // Not tiny.
        (format!("<div style=\"width:600px;height:300px\"><img src=\"{HERO}\" style=\"width:100%;height:100%\"></div>"), 0),
        (format!("<div><img src=\"{HERO}\" style=\"width:100%\"></div>"), 0),
        (format!("<div style=\"width:2px;min-width:300px\"><img src=\"{HERO}\" style=\"width:100%\"></div>"), 0),
        // The old readings: no sized parent.
        (format!("<img src=\"{HERO}\" style=\"height:0%\" width=\"600\" height=\"300\">"), 0),
        (format!("<img src=\"{HERO}\" width=\"1%\" height=\"1%\">"), 0),
        (format!("<img src=\"{PIXEL}\" style=\"width:0%\" width=\"600\">"), 1),
        // A closed sibling's size doesn't leak.
        (format!("<div style=\"width:2px\"></div><img src=\"{HERO}\" style=\"width:100%\">"), 0),
        // A % height needs a definite height: an auto-height box stops the walk.
        (format!("<div style=\"height:2px\"><div><img src=\"{HERO}\" style=\"height:100%\"></div></div>"), 0),
        (format!("<div style=\"height:2px\"><img src=\"{PIXEL}\" style=\"height:100%\"></div>"), 1),
        // Percentages of percentages with nothing definite at the top.
        (format!("<div style=\"width:100%\"><div style=\"width:50%\"><img src=\"{HERO}\" style=\"width:100%\"></div></div>"), 0),
    ];
    for (html, want) in &cases {
        assert_trackers(&[(html.as_str(), *want)]);
    }
}

#[test]
fn a_zero_in_any_length_unit_is_a_tracker() {
    // #2932: every zero length is 0 px, whatever the unit.
    for unit in [
        "lh", "rlh", "svw", "svh", "dvw", "dvh", "lvw", "lvh", "vi", "vb", "cqw", "cqh", "cqi",
        "cap", "ic", "rex", "rch", "rcap", "ric", "svmin", "dvmax",
    ] {
        let html = format!("<img src=\"{PIXEL}\" style=\"width:0{unit};height:0{unit}\">");
        assert_trackers(&[(html.as_str(), 1)]);
    }
    // A non-zero one of a unit the table can't price, and an unknown unit, stay kept.
    for style in [
        "width:1lh;height:1lh",
        "width:0foo;height:0foo",
        "width:5svw",
    ] {
        let html = format!("<img src=\"{HERO}\" style=\"{style}\" width=\"600\" height=\"300\">");
        assert_trackers(&[(html.as_str(), 0)]);
    }
}

/// #2941 review: where the box a `%` or `em` is measured against can't be
/// told, the image is read as it was before (a `%` is at most 4 px per percent,
/// an `em` is 16 px), so no visible image is removed and no tracker loaded that
/// was removed.
fn wrapped(wrap: &str, close: &str, src: &str, style: &str) -> String {
    format!("{wrap}<img src=\"{src}\" style=\"{style}\">{close}")
}

fn check_old_reading(cases: Vec<(String, u32)>) {
    let cases: Vec<(&str, u32)> = cases.iter().map(|(h, n)| (h.as_str(), *n)).collect();
    assert_trackers(&cases);
}

/// #2941 review 1: an inline box has no width, a table grows past its cells.
#[test]
fn an_inline_box_or_table_cell_does_not_set_the_box_a_percentage_measures() {
    let wrapped_hero = |w: &str, c: &str, st: &str| wrapped(w, c, HERO, st);
    let wrapped_pixel = |w: &str, c: &str, st: &str| wrapped(w, c, PIXEL, st);
    check_old_reading(vec![
        // Blocking 1: an inline box has no width, a table grows past its cells.
        (
            wrapped_hero("<span style=\"width:1px\">", "</span>", "width:100%"),
            0,
        ),
        (
            wrapped_hero(
                "<a href=\"https://e.example/\" style=\"width:1px\">",
                "</a>",
                "width:100%",
            ),
            0,
        ),
        (
            wrapped_pixel("<span style=\"width:100000px\">", "</span>", "width:0.5%"),
            1,
        ),
        (
            wrapped_hero(
                "<table width=\"600\"><tr><td width=\"1\">",
                "</td></tr></table>",
                "width:100%",
            ),
            0,
        ),
        // A shrink-to-fit or floated box's auto width isn't its parent's.
        (
            wrapped_hero(
                "<div style=\"width:2px\"><div style=\"float:left\">",
                "</div></div>",
                "width:100%",
            ),
            0,
        ),
    ]);
}

/// #2941 review 2: auto, inherit and the like make the size unknown.
#[test]
fn a_size_that_cannot_be_priced_is_unknown_not_skipped() {
    let wrapped_hero = |w: &str, c: &str, st: &str| wrapped(w, c, HERO, st);
    check_old_reading(vec![
        // Blocking 2: a value that can't be priced makes the size unknown.
        (
            wrapped_hero(
                "<div style=\"width:2px;width:auto\">",
                "</div>",
                "width:100%",
            ),
            0,
        ),
        (
            wrapped_hero(
                "<div style=\"width:2px;width:inherit\">",
                "</div>",
                "width:100%",
            ),
            0,
        ),
        // `font:inherit` under a zero font was here; it is the parent's 0 px
        // now (#2945), so `the_tracker_check_reads_fonts_as_the_visible_text_check_does`
        // has it. An unreadable font is still unknown: `ancestors`' unit tests.
    ]);
}

/// #2941 review 5: a padded or bordered box has no definite content size.
#[test]
fn padding_and_border_are_not_part_of_the_content_box() {
    let wrapped_hero = |w: &str, c: &str, st: &str| wrapped(w, c, HERO, st);
    let wrapped_pixel = |w: &str, c: &str, st: &str| wrapped(w, c, PIXEL, st);
    check_old_reading(vec![
        // Blocking 5: padding and border are not part of the content box.
        (
            wrapped_pixel(
                "<div style=\"box-sizing:border-box;width:1000px;padding:0 499px\">",
                "</div>",
                "width:0.5%;height:0.5%",
            ),
            1,
        ),
        (
            wrapped_hero(
                "<div style=\"width:2px;border:1px solid red\">",
                "</div>",
                "width:100%",
            ),
            0,
        ),
        (
            wrapped_hero(
                "<div style=\"width:2px\"><div style=\"padding:10px\">",
                "</div></div>",
                "width:100%",
            ),
            0,
        ),
        (
            wrapped_hero(
                "<blockquote style=\"width:2px\"><blockquote>",
                "</blockquote></blockquote>",
                "width:100%",
            ),
            0,
        ),
    ]);
}

#[test]
fn viewport_units_are_priced_at_a_320px_viewport() {
    // #2939, the lead's decision: every viewport unit at a 320 px viewport,
    // 1vw = 3.2 px, with the small, large and dynamic prefixes too.
    let img = |src: &str, style: &str| format!("<img src=\"{src}\" style=\"{style}\">");
    let mut cases: Vec<(String, u32)> = [
        "width:0.5vw",    // 1.6 px
        "width:0.6vw",    // 1.92 px (2.4 px at the old 400 px)
        "width:0.62vw",   // 1.984 px
        "width:0.5svw",   // 1.6 px
        "width:0.5dvh",   // 1.6 px
        "width:0.5vmin",  // 1.6 px
        "height:0.5lvh",  // 1.6 px
        "width:0.6vi",    // 1.92 px
        "height:0.6vb",   // 1.92 px
        "width:0.6dvmax", // 1.92 px
        "max-width:0.6svmin",
        "WIDTH:0.6LVW",
    ]
    .iter()
    .map(|s| (img(PIXEL, s), 1))
    .collect();
    cases.extend(
        [
            "width:1vw",    // 3.2 px
            "width:1.1vw",  // 3.52 px
            "width:0.7vw",  // 2.24 px
            "width:0.63vw", // 2.016 px
            "width:1svw",
            "height:1lvh",
            "width:1dvmin",
            // A container can be any size: only a zero is priced.
            "width:0.5cqw",
        ]
        .iter()
        .map(|s| (img(HERO, s), 0)),
    );
    // A viewport-sized wrapper is a definite width: 50% of 0.6vw is 0.96 px.
    cases.push((
        format!("<div style=\"width:0.6svw\"><img src=\"{PIXEL}\" style=\"width:50%\"></div>"),
        1,
    ));
    // A minimum in a viewport unit is priced at 400 px, as before #2939
    // (#2939 self-review): 0.6vw is 2.4 px and holds the image open; 0.5vw
    // is 2 px and 0.2vw 0.8 px, which hold nothing open.
    cases.push((img(HERO, "width:1px;min-width:0.6svw"), 0));
    cases.push((img(HERO, "height:1px;min-height:0.6vh"), 0));
    cases.push((img(HERO, "width:1px;min-width:1svw"), 0));
    cases.push((img(PIXEL, "width:1px;min-width:0.1svw"), 1));
    cases.push((img(PIXEL, "width:1px;min-width:0.2vw"), 1));
    cases.push((img(PIXEL, "width:0.5vw;min-width:0.5vw"), 1));
    cases.push((
        format!(
            "<div style=\"width:1px;min-width:0.2vw\"><img src=\"{PIXEL}\" style=\"width:100%\"></div>"
        ),
        1,
    ));
    for (html, want) in &cases {
        assert_trackers(&[(html.as_str(), *want)]);
    }
}

#[test]
fn a_viewport_font_size_sets_the_tracker_checks_font() {
    // #2939: `0.5svw` is 1.6 px at a 320 px viewport, so a 1em image is too.
    let cases: Vec<(String, u32)> = vec![
        (format!("<div style=\"font-size:0.5svw\"><img src=\"{PIXEL}\" style=\"width:1em;height:1em\"></div>"), 1),
        (format!("<div style=\"font-size:0.6dvh\"><img src=\"{PIXEL}\" style=\"width:1em;height:1em\"></div>"), 1),
        // The `font` shorthand's size too (#2939 self-review). The style
        // filter keeps a shorthand only with a size it reads, which a
        // prefixed viewport unit is not: that one is dropped, never drawn.
        (format!("<div style=\"font:0.5svw serif\"><img src=\"{HERO}\" style=\"width:1em;height:1em\"></div>"), 0),
        (format!("<div style=\"font:italic 0.6vw/1.2 serif\"><img src=\"{PIXEL}\" style=\"width:1em;height:1em\"></div>"), 1),
        (format!("<div style=\"font:5svw serif\"><img src=\"{HERO}\" style=\"width:1em;height:1em\"></div>"), 0),
        // 5svw is 16 px: kept.
        (format!("<div style=\"font-size:5svw\"><img src=\"{HERO}\" style=\"width:1em;height:1em\"></div>"), 0),
    ];
    for (html, want) in &cases {
        assert_trackers(&[(html.as_str(), *want)]);
    }
}

#[test]
fn css_math_is_dropped_before_the_tracker_check() {
    // #2939: the style filter lets no `calc()`, `min()`, `max()` or `clamp()`
    // through (only colour functions take a `(`), so the browser never sees
    // one: the image is drawn at its own size, here its HTML attributes, and
    // the check reads what is drawn.
    let deep = format!("{}1px", "calc(".repeat(10_000));
    let values = [
        "calc(1px*0)",
        "calc(0*1px)",
        "calc(2px)",
        "calc(1px - 1px)",
        "min(1px,100%)",
        "max(0px,1px)",
        "clamp(0px,1px,2px)",
        "calc(min(1px,3px)*1)",
        "-webkit-calc(0px)",
        "-moz-calc(0px)",
        "CALC(0px)",
        "calc(1em*0)",
        "var(--x)",
        "env(x)",
        deep.as_str(),
    ];
    for value in values {
        let html = format!(
            "<img src=\"{HERO}\" width=\"600\" height=\"300\" style=\"width:{value};height:{value};max-width:{value}\">"
        );
        assert_trackers(&[(html.as_str(), 0)]);
        let out = run(&html, true).html.to_ascii_lowercase();
        for function in ["calc(", "min(", "max(", "clamp(", "var(", "env("] {
            assert!(!out.contains(function), "{value}: {out}");
        }
    }
    // The declaration before a dropped one is what the browser draws.
    assert_trackers(&[
        (
            format!("<img src=\"{PIXEL}\" style=\"width:1px;width:calc(100px)\">").as_str(),
            1,
        ),
        (
            format!("<div style=\"font-size:0;font-size:calc(1em)\"><img src=\"{PIXEL}\" style=\"width:1em;height:1em\"></div>").as_str(),
            1,
        ),
        (
            format!("<div style=\"width:2px;width:min(100px,50%)\"><img src=\"{PIXEL}\" style=\"width:100%\"></div>").as_str(),
            1,
        ),
        // A dropped minimum holds nothing open.
        (
            format!("<img src=\"{PIXEL}\" style=\"width:1px;min-width:calc(100px)\">").as_str(),
            1,
        ),
    ]);
}
