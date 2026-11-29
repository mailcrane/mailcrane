//! #976: hidden text inside a link can't stop the "text names another site"
//! warning. Each route goes through the real sanitiser and the real check.

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::links::{check_link, LinkWarning};
use mailcrane_mime::{sanitize_html, SanitizeOptions};

const EVIL: &str = "https://evil.example/login";

fn cid(id: &str) -> String {
    format!("mailcrane-cid://msg-1/{id}")
}

/// The text the sanitiser collects for each link in `html`.
fn links(html: &str) -> Vec<(String, String)> {
    let raw = format!(
        "Subject: t\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{html}\r\n"
    );
    let parsed = mailcrane_mime::parse_message(raw.as_bytes()).expect("parses");
    let html = parsed.text_html.expect("has HTML");
    let out = sanitize_html(
        &html,
        &SanitizeOptions {
            allow_remote_content: false,
            cid_url: cid,
        },
    );
    out.links.into_iter().map(|l| (l.href, l.text)).collect()
}

/// The site a mismatch warning names for the first link, if any.
fn warned_site(html: &str) -> Option<String> {
    let links = links(html);
    let (href, text) = links.first().expect("one link");
    check_link(href, Some(text))
        .warnings
        .into_iter()
        .find_map(|w| match w {
            LinkWarning::TextHostMismatch { text_host } => Some(text_host),
            _ => None,
        })
}

fn link(inner: &str) -> String {
    format!("<p><a href=\"{EVIL}\">{inner}</a></p>")
}

#[test]
fn every_route_still_warns_naming_the_visible_site() {
    let routes: &[(&str, String)] = &[
        // 1. Hidden whitespace.
        ("1 font-size:0 space", link("paypal.com<span style=\"font-size:0\"> .</span>")),
        // 2. Zero-width and format characters, no CSS.
        ("2 zero-width space", link("pay&#8203;pal.com")),
        ("2 soft hyphen", link("pay&shy;pal.com")),
        ("2 word joiner", link("pay&#8288;pal.com")),
        ("2 BOM", link("pay&#65279;pal.com")),
        ("2 ZWNJ", link("pay&#8204;pal.com")),
        ("2 ZWJ", link("pay&#8205;pal.com")),
        // 3. Bidi controls: `\u{202E}moc.lapyap` is drawn as `paypal.com`, but is
        // `moc.lapyap` to a parser. Stripped, it's a host that isn't evil.example.
        ("3 bidi override", link("&#8238;moc.lapyap")),
        ("3 bidi isolate", link("pay&#8294;pal.com&#8297;")),
        // 4. Hidden punctuation without whitespace.
        ("4 hidden !", link("paypal<span style=\"font-size:0\">!</span>.com")),
        // 5. Tiny but not zero.
        ("5 0.01em", link("paypal<span style=\"font-size:0.01em\">!</span>.com")),
        ("5 1%", link("paypal<span style=\"font-size:1%\"> x</span>.com")),
        ("5 0.5px", link("paypal<span style=\"font-size:0.5px\">!</span>.com")),
        ("5 font shorthand", link("paypal<span style=\"font:0/0 a\">!</span>.com")),
        // 6. Text in the background's colour.
        ("6 own background", link("paypal<span style=\"color:#fff;background-color:#fff\">!</span>.com")),
        ("6 white page", link("paypal<span style=\"color:white\">!</span>.com")),
        (
            "6 cell bgcolor",
            format!(
                "<table><tr><td bgcolor=\"#0057b8\" style=\"color:#fff\"><a href=\"{EVIL}\" style=\"color:#fff\">paypal<span style=\"color:#0057b8\">!</span>.com</a></td></tr></table>"
            ),
        ),
        ("6 font color", link("paypal<font color=\"#ffffff\">!</font>.com")),
        // 7. Transparent.
        ("7 transparent", link("paypal<span style=\"color:transparent\">!</span>.com")),
        ("7 rgba 0", link("paypal<span style=\"color:rgba(0,0,0,0)\">!</span>.com")),
        ("7 hsla 0", link("paypal<span style=\"color:hsla(0,0%,0%,0)\">!</span>.com")),
        // 8. Collapsed letters.
        ("8 letter-spacing", link("paypal<span style=\"letter-spacing:-999px\">!</span>.com")),
        // 9. A pushed-out block.
        ("9 text-indent", link("paypal.com<div style=\"text-indent:-9999px\">! junk</div>")),
        // Found while fixing: spaces closed up, dot lookalikes, narrow spaces.
        ("negative word-spacing", link("paypal<span style=\"word-spacing:-1em\"> </span>.com")),
        ("negative margin pulls over a space", link("paypal <span style=\"margin-left:-0.3em\">.com</span>")),
        ("negative right margin", link("<span style=\"margin-right:-0.3em\">paypal</span> .com")),
        ("hair space", link("paypal&#8202;.com")),
        ("one dot leader", link("paypal&#8228;com")),
        ("pushed far down", link("paypal<span style=\"vertical-align:-9999px\">!</span>.com")),
        // Any host-like word counts, not only text that is one whole.
        ("in a sentence", link("Log in at paypal.com now")),
    ];
    for (name, html) in routes {
        assert_eq!(
            warned_site(html).as_deref(),
            Some("paypal.com"),
            "route {name}: {html}"
        );
    }
}

#[test]
fn ordinary_links_dont_warn() {
    let quiet = [
        "<a href=\"https://example.org/\">example.org</a>".to_owned(),
        "<a href=\"https://example.org/\">informa&shy;tion</a>".to_owned(),
        "<a href=\"https://example.org/\">Read more</a>".to_owned(),
        "<a href=\"https://www.example.org/x\">Visit www.example.org today</a>".to_owned(),
        // A white-on-blue button is visible.
        "<a href=\"https://example.org/\" style=\"color:#fff;background-color:#0057b8\">example.org</a>".to_owned(),
        "<a href=\"https://example.org/\">Write to help@paypal.com</a>".to_owned(),
        "<a href=\"https://example.org/\">(example.org)</a>".to_owned(),
    ];
    for html in quiet {
        assert_eq!(warned_site(&html), None, "{html}");
    }
}

#[test]
fn a_visible_host_inside_a_white_on_blue_button_still_warns() {
    let html =
        format!("<a href=\"{EVIL}\" style=\"color:#fff;background-color:#0057b8\">paypal.com</a>");
    assert_eq!(warned_site(&html).as_deref(), Some("paypal.com"));
}

#[test]
fn the_collected_text_is_what_the_reader_sees() {
    // The confirm-links dialog shows this text too (MessageViewModel), so it gets the cleaned form.
    let got = links(&link(
        "pay&#8203;pal<span style=\"font-size:0\">!</span>.com<br>now",
    ));
    // The first part is what the reader sees; the full text follows when it differs.
    let text = got.first().map(|(_, t)| t.as_str()).unwrap_or_default();
    let mut parts = text.split(mailcrane_mime::LINK_TEXT_PARTS);
    assert_eq!(parts.next(), Some("paypal.com now"));
    assert_eq!(parts.next(), Some("paypal!.comnow"));
}

#[test]
fn a_wrong_guess_about_hidden_text_cant_drop_a_visible_host() {
    // #990 self-review: the visible-text model isn't a browser, so the full text is checked too.
    let cases: &[(&str, String)] = &[
        ("link colour beats a white parent", format!("<p style=\"color:#fff\"><a href=\"{EVIL}\">paypal.com</a></p>")),
        ("heading size beats a tiny parent", format!("<span style=\"font-size:4px\"><a href=\"{EVIL}\"><h1>paypal.com</h1></a></span>")),
        ("see-through background", link("<span style=\"background-color:rgba(0,0,0,0.11)\">paypal.com</span>")),
        ("earlier !important wins", link("<span style=\"color:#000 !important;color:#fff\">paypal.com</span>")),
        ("text-indent on an inline", link("<span style=\"text-indent:-9999px\">paypal.com</span>")),
        ("negative right margin only pulls what follows", link("<span style=\"margin-right:-200px\">paypal.com</span>")),
        ("vertical-align on a cell", format!("<table><tr><td style=\"vertical-align:-9999px\"><a href=\"{EVIL}\">paypal.com</a></td></tr></table>")),
        (
            "an inline div",
            format!("<a href=\"{EVIL}\">paypal<div style=\"display:inline\">.com</div></a>"),
        ),
        ("an override ended by a block", format!("<a href=\"{EVIL}\">&#8238;<div>paypal.com/login</div></a>")),
        ("invisible padding past the budget", link(&format!("{}<b>paypal.com</b>", "&#8203;".repeat(600)))),
        ("negative font size is invalid", link("<span style=\"font-size:-5px\">paypal.com</span>")),
        ("legacy bgcolor without #", format!("<table><tr><td bgcolor=\"0057b8\"><a href=\"{EVIL}\" style=\"color:#fff\">paypal.com</a></td></tr></table>")),
        ("white text, as on a darkened page", link("<span style=\"color:#fff\">paypal.com</span>")),
    ];
    for (name, html) in cases {
        assert_eq!(
            warned_site(html).as_deref(),
            Some("paypal.com"),
            "{name}: {html}"
        );
    }
}

#[test]
fn file_and_code_names_in_a_sentence_arent_sites() {
    // #990 self-review: words in a sentence count only with a scheme, `www.` or a known domain ending.
    for (href, text) in [
        ("https://nodejs.org/", "Learn Node.js today"),
        ("https://github.com/x/y", "See README.md"),
        ("https://github.com/x/y", "edit main.rs here"),
        ("https://example.org/", "Click here.Thanks"),
    ] {
        let html = format!("<a href=\"{href}\">{text}</a>");
        assert_eq!(warned_site(&html), None, "{text}");
    }
    // A single word still counts as before, whatever its ending.
    let html = format!("<a href=\"{EVIL}\">README.md</a>");
    assert_eq!(warned_site(&html).as_deref(), Some("readme.md"));
}
