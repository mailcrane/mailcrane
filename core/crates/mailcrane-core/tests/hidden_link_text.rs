//! #976: hidden text inside a link can't stop the "text names another site"
//! warning. Each route goes through the real sanitiser and the real check.

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::links::{check_link, check_tapped_link, LinkWarning};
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

/// Every route from spec's gap check, and the ones found since, as a link's inner HTML.
// Negative margins that pulled one word over the space before or after it were routes too, until #1013 made
// the sanitiser drop every negative margin: the space then shows, so there's nothing to warn about.
const ROUTES: &[(&str, &str)] = &[
    ("1 font-size:0 space", "paypal.com<span style=\"font-size:0\"> .</span>"),
    ("2 zero-width space", "pay&#8203;pal.com"),
    ("2 soft hyphen", "pay&shy;pal.com"),
    ("2 word joiner", "pay&#8288;pal.com"),
    ("2 BOM", "pay&#65279;pal.com"),
    ("2 ZWNJ", "pay&#8204;pal.com"),
    ("2 ZWJ", "pay&#8205;pal.com"),
    ("3 bidi override", "&#8238;moc.lapyap"),
    ("3 a hidden bidi override", "<span style=\"font-size:0\">&#8238;</span>moc.lapyap"),
    ("3 bidi isolate", "pay&#8294;pal.com&#8297;"),
    ("4 hidden !", "paypal<span style=\"font-size:0\">!</span>.com"),
    ("5 0.01em", "paypal<span style=\"font-size:0.01em\">!</span>.com"),
    ("5 1%", "paypal<span style=\"font-size:1%\"> x</span>.com"),
    ("5 0.5px", "paypal<span style=\"font-size:0.5px\">!</span>.com"),
    ("5 an exponent", "paypal<span style=\"font-size:0e0px\">!</span>.com"),
    ("5 font shorthand", "paypal<span style=\"font:0/0 a\">!</span>.com"),
    ("6 own background", "paypal<span style=\"color:#fff;background-color:#fff\">!</span>.com"),
    ("6 white page", "paypal<span style=\"color:white\">!</span>.com"),
    ("6 font color", "paypal<font color=\"#ffffff\">!</font>.com"),
    ("7 transparent", "paypal<span style=\"color:transparent\">!</span>.com"),
    ("7 rgba 0", "paypal<span style=\"color:rgba(0,0,0,0)\">!</span>.com"),
    ("7 hsla 0", "paypal<span style=\"color:hsla(0,0%,0%,0)\">!</span>.com"),
    ("8 letter-spacing", "paypal<span style=\"letter-spacing:-999px\">!</span>.com"),
    ("9 text-indent", "paypal.com<div style=\"text-indent:-9999px\">! junk</div>"),
    ("9 text-indent in percent", "paypal.com<div style=\"text-indent:-100%\">! junk</div>"),
    ("negative word-spacing", "paypal<span style=\"word-spacing:-0.2em\"> </span>.com"),
    ("hair space", "paypal&#8202;.com"),
    ("one dot leader", "paypal&#8228;com"),
    ("a Lisu tone mark drawn as a dot", "paypal&#42232;com"),
    ("a Syriac full stop", "paypal&#1793;com"),
    ("pushed far down", "paypal<span style=\"vertical-align:-9999px\">!</span>.com"),
    ("an inline div", "paypal<div style=\"display:inline\">.com</div>"),
    ("a floated div", "paypal<div style=\"float:left\">.com</div>"),
    ("whitespace padding past the budget", "                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                <b>paypal.com</b>"),
];

#[test]
fn every_route_still_warns_naming_the_visible_site() {
    // The whole link, and the same inside a sentence (#990 review): each warns naming paypal.com.
    for (name, inner) in ROUTES {
        for html in [
            format!("<a href=\"{EVIL}\">{inner}</a>"),
            format!("<a href=\"{EVIL}\">Log in at {inner} now</a>"),
        ] {
            assert_eq!(
                warned_site(&html).as_deref(),
                Some("paypal.com"),
                "route {name}: {html}"
            );
        }
    }
    let cell = format!(
        "<table><tr><td bgcolor=\"#0057b8\" style=\"color:#fff\"><a href=\"{EVIL}\" style=\"color:#fff\">paypal<span style=\"color:#0057b8\">!</span>.com</a></td></tr></table>"
    );
    assert_eq!(
        warned_site(&cell).as_deref(),
        Some("paypal.com"),
        "6 cell bgcolor"
    );
    // A margin pulling over the space before it doesn't eat the line break too (#990 review).
    let pulled = format!(
        "<a href=\"{EVIL}\">Visit<br><span style=\"margin-left:-1px\">paypal.com</span></a>"
    );
    assert_eq!(warned_site(&pulled).as_deref(), Some("paypal.com"));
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
        // A line break isn't joined into one word (#990 review: `atexample.org`).
        "<a href=\"https://example.org/\">Look at<br>example.org</a>".to_owned(),
        "<a href=\"https://example.org/\">Look at<div>example.org</div></a>".to_owned(),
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
    assert_eq!(parts.next(), Some("paypal!.com now"));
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
    // A country code in a sentence counts (#990 review), and so does a longer common ending.
    for text in ["Log in at swedbank.lt now", "Visit paypal.support today"] {
        let html = format!("<a href=\"{EVIL}\">{text}</a>");
        assert!(warned_site(&html).is_some(), "{text}");
    }
    // A single word still counts as before, whatever its ending.
    let html = format!("<a href=\"{EVIL}\">README.md</a>");
    assert_eq!(warned_site(&html).as_deref(), Some("readme.md"));
}

#[test]
fn the_hidden_link_text_fixture_warns_on_every_link() {
    // AGENTS.md section 7: a fixture for the MIME change. Each link goes to example.net, and its visible text
    // reads example.com, hidden a different way.
    let path = format!(
        "{}/../../../tests/fixtures/mime/hidden-link-text.eml",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read_to_string(path)
        .expect("fixture")
        .replace("\r\n", "\n")
        .replace('\n', "\r\n");
    let parsed = mailcrane_mime::parse_message(raw.as_bytes()).expect("parses");
    let html = parsed.text_html.expect("has HTML");
    let out = sanitize_html(
        &html,
        &SanitizeOptions {
            allow_remote_content: false,
            cid_url: cid,
        },
    );
    // Link 6 has a blank Braille pattern (U+2800) for its space (#1268).
    assert_eq!(out.links.len(), 6);
    for link in out.links {
        let warned = check_link(&link.href, Some(&link.text))
            .warnings
            .into_iter()
            .find_map(|w| match w {
                LinkWarning::TextHostMismatch { text_host } => Some(text_host),
                _ => None,
            });
        assert_eq!(warned.as_deref(), Some("example.com"), "{link:?}");
    }
}

/// #1268: a URL with something glued in front of its scheme, or behind a blank Braille
/// pattern, still names its site.
#[test]
fn a_prefix_before_the_scheme_hides_no_site() {
    for inner in [
        "Verify:https://bank.example/login",
        "Verify:HTTPS://bank.example/login",
        "&#x2800;https://bank.example/",
        "Log in at&#x2800;https://bank.example/",
        "&#x2192;www.bank.example",
        // #1268 self-review: an `@` before a scheme isn't an address, and a
        // marker earlier in the word that names nothing doesn't hide one after it.
        "@https://bank.example/login",
        "Verify@https://bank.example/",
        "x.www.:https://bank.example/",
        "https:x.www.:https://bank.example/",
    ] {
        assert_eq!(
            warned_site(&link(inner)).as_deref(),
            Some("bank.example"),
            "{inner}"
        );
    }
}

/// #1268: text and target that agree after such a prefix give no warning.
#[test]
fn a_prefix_before_the_right_site_warns_nothing() {
    let html =
        "<p><a href=\"https://bank.example/login\">Verify:https://bank.example/login</a></p>";
    assert_eq!(warned_site(html), None);
    // An address isn't a host, whatever follows it.
    assert_eq!(warned_site(&link("help@www.bank.example")), None);
}

/// #1268 self-review: a blank Braille pattern reads as the space it looks like,
/// so it can't join the word before it onto the host.
#[test]
fn a_blank_braille_pattern_splits_words() {
    let inner = "Log in at&#x2800;example.co.uk";
    assert_eq!(warned_site(&link(inner)).as_deref(), Some("example.co.uk"));
    let html = format!("<p><a href=\"https://example.co.uk/\">{inner}</a></p>");
    assert_eq!(warned_site(&html), None);
}

/// #2279: an image's `alt` is drawn in its place when the image doesn't load
/// (remote images are blocked by default), so it is link text the check reads.
#[test]
fn an_image_alt_naming_another_site_warns() {
    let img = "<img src=\"https://example.org/x.png\" alt=\"https://example.com/login\">";
    let html = format!("<p><a href=\"https://example.net/\">{img}</a></p>");
    assert_eq!(warned_site(&html).as_deref(), Some("example.com"));
    // Same host: nothing to warn about.
    let html = format!("<p><a href=\"https://example.com/\">{img}</a></p>");
    assert_eq!(warned_site(&html), None);
    // An ordinary logo link: its alt is its text, and isn't a host.
    let html = "<p><a href=\"https://acme.example/\"><img alt=\"Acme\"></a></p>";
    assert_eq!(
        links(html),
        [("https://acme.example/".into(), "Acme".into())]
    );
    assert_eq!(warned_site(html), None);
}

/// The warnings for a tap on the first link in `html`, as the app checks it.
fn tap_warnings(html: &str) -> Vec<LinkWarning> {
    let links = links(html);
    let pairs: Vec<(&str, &str)> = links
        .iter()
        .map(|(h, t)| (h.as_str(), t.as_str()))
        .collect();
    let (href, _) = pairs.first().expect("one link");
    check_tapped_link(href, href, &pairs).warnings
}

fn mismatch(host: &str) -> LinkWarning {
    LinkWarning::TextHostMismatch {
        text_host: host.into(),
    }
}

/// #2279 review: an alt beside drawn text can't complete the href's host
/// out of a host the reader sees, whatever happens to its box: the warning
/// the text gave before alts were read still fires, and the link also
/// warns that its text was not checked.
#[test]
fn an_alt_beside_text_never_silences_the_warning() {
    let paypal = "https://paypal.company.net/";
    for (name, inner) in [
        (
            "not drawn",
            "https://paypal.com<img src=\"cid:x\" width=\"5\" height=\"5\" alt=\"pany.net\">",
        ),
        (
            "set apart",
            "https://paypal.com<img hspace=\"8\" alt=\"pany.net\">",
        ),
        (
            "margin",
            "https://paypal.com<img style=\"margin-left:8px\" alt=\"pany.net\">",
        ),
        (
            "block",
            "<img style=\"display:block\" alt=\"https://paypal.com\">pany.net",
        ),
    ] {
        let html = format!("<p><a href=\"{paypal}\">{inner}</a></p>");
        let warnings = tap_warnings(&html);
        assert!(
            warnings.contains(&mismatch("paypal.com")),
            "{name}: {warnings:?}"
        );
        assert!(
            warnings.contains(&LinkWarning::TextNotChecked),
            "{name}: {warnings:?}"
        );
    }
    // Without the alt, the same warning: the one main gave.
    let html = format!("<p><a href=\"{paypal}\">https://paypal.com</a></p>");
    assert_eq!(tap_warnings(&html), [mismatch("paypal.com")]);
}

/// #2279 review: bidi controls don't cross an alt's box.
#[test]
fn an_alt_does_not_end_or_start_an_override_in_the_text() {
    // An empty alt's pop doesn't end the text's override: drawn as
    // https://paypal.com, as before alts were read.
    let html = "<p><a href=\"https://example.net/\">&#x202E;moc.lap<img alt=\"&#x202C;\">yap//:sptth</a></p>";
    assert_eq!(tap_warnings(html), [mismatch("paypal.com")]);
    // An alt drawn reversed on its own is read as drawn.
    let html =
        "<p><a href=\"https://example.net/\"><img alt=\"&#x202E;moc.lapyap//:sptth\"></a></p>";
    assert_eq!(tap_warnings(html), [mismatch("paypal.com")]);
    // A space at the alt's edge can't split a host unseen: not checked.
    let html = "<p><a href=\"https://example.net/\">https://paypal<img alt=\" .com\"></a></p>";
    assert!(tap_warnings(html).contains(&LinkWarning::TextNotChecked));
}

/// #2303: text in a floated element is drawn at the side of the line (CSS
/// 2.1 §9.5), so beside other text in the link it isn't drawn in the order
/// it's read: `.com<float>example</float>` reads `.comexample` and shows
/// `example.com`. Such a link's text is marked not checked.
fn not_checked(html: &str) -> bool {
    let links = links(html);
    let ends_cut = links
        .first()
        .is_some_and(|(_, text)| text.ends_with(mailcrane_mime::LINK_TEXT_CUT));
    let warns = tap_warnings(html).contains(&LinkWarning::TextNotChecked);
    assert_eq!(ends_cut, warns, "{html}: {links:?}");
    warns
}

/// A `div` around it, so a block inside the link stays inside it.
fn example_net(inner: &str) -> String {
    format!("<div><a href=\"https://example.net/\">{inner}</a></div>")
}

#[test]
fn floated_text_beside_other_text_is_not_checked() {
    for inner in [
        ".com<span style=\"float:left\">example</span>",
        "example<span style=\"float:right\">.com</span>",
        ".com<div style=\"float:left\">example</div>",
        ".com<b style=\"float:left\">example</b>",
        ".com<font style=\"float:left\">example</font>",
        ".com<span style=\"float: LEFT\">example</span>",
        // A float inside a float, and one inside a plain wrapper.
        ".com<span style=\"float:left\"><span style=\"float:right\">example</span></span>",
        ".com<span><span style=\"float:left\">example</span></span>",
        // An `<a>` without `href` inside (in a cell, or the parser closes
        // the link): its text is the link's.
        ".com<table><tr><td><a style=\"float:left\">example</a></td></tr></table>",
        // A table the old `align` floats (HTML §15.3.8).
        ".com<table align=\"left\"><tr><td>example</td></tr></table>",
        // Closed before the other text: drawn first or last, not known.
        "<span style=\"float:left\">example</span>.com",
        // A floated image's alt beside text, and an image in a float.
        ".com<span style=\"float:left\"><img alt=\"example\"></span>",
        "<span style=\"float:left\"><img alt=\"example\"></span>.com",
        // Hidden floated text marks it too: a false warning harms nothing.
        "example.com<span style=\"float:left;font-size:0\">x</span>",
    ] {
        assert!(not_checked(&example_net(inner)), "{inner}");
    }
    // In a table cell.
    let html = "<table><tr><td><a href=\"https://example.net/\">.com<span style=\"float:left\">example</span></a></td></tr></table>";
    assert!(not_checked(html));
}

#[test]
fn a_float_that_moves_nothing_in_the_link_is_checked() {
    for inner in [
        // The only content: one piece, one order.
        "<span style=\"float:left\">https://example.net/</span>",
        "example.com",
        "example<span style=\"float:none\">.com</span>",
        // The last declaration wins.
        "example<span style=\"float:left;float:none\">.com</span>",
        // Nothing to read in the float.
        "example.com<span style=\"float:left\"> </span>",
        "example.com<span style=\"float:left\">&#8203;</span>",
        "example.com<span style=\"float:left\"></span>",
    ] {
        assert!(!not_checked(&example_net(inner)), "{inner}");
    }
    // A float around the link moves it whole.
    let html = "<p><span style=\"float:left\">see <a href=\"https://example.net/\">example.com</a></span></p>";
    assert!(!not_checked(html));
    let html = "<p><a style=\"float:left\" href=\"https://example.net/\">example.com</a></p>";
    assert!(!not_checked(html));
    // The only content still gives the warning its host gave.
    let html = "<p><a href=\"https://example.net/\"><span style=\"float:left\">https://paypal.com</span></a></p>";
    assert_eq!(tap_warnings(html), [mismatch("paypal.com")]);
}

#[test]
fn a_float_never_silences_the_mismatch() {
    let html = example_net("https://paypal.com<span style=\"float:right\">/login</span>");
    let warnings = tap_warnings(&html);
    assert!(warnings.contains(&mismatch("paypal.com")), "{warnings:?}");
    assert!(
        warnings.contains(&LinkWarning::TextNotChecked),
        "{warnings:?}"
    );
}

#[test]
fn nested_links_are_judged_by_their_own_floats() {
    // The float is inside the inner link only: the outer one's text is
    // read in order.
    let html = "<div><a href=\"https://example.net/\">example.com<table><tr><td><a href=\"https://example.org/\">.org<span style=\"float:left\">x</span></a></td></tr></table></a></div>";
    let links = links(html);
    assert_eq!(links.len(), 2, "{links:?}");
    let cut = mailcrane_mime::LINK_TEXT_CUT;
    assert!(!links[0].1.ends_with(cut), "{links:?}");
    assert!(links[1].1.ends_with(cut), "{links:?}");
}

#[test]
fn a_float_keeps_the_other_cut_marks() {
    // Long text and a float: still marked, once.
    let long = "x".repeat(mailcrane_mime::MAX_LINK_TEXT_CHARS + 10);
    let html = example_net(&format!("{long}<span style=\"float:left\">example</span>"));
    let links = links(&html);
    let text = &links[0].1;
    assert!(text.ends_with(mailcrane_mime::LINK_TEXT_CUT), "{text}");
    assert_eq!(text.matches(mailcrane_mime::LINK_TEXT_CUT).count(), 1);
}

/// #2303, same root cause: a direction reorders text and boxes (UAX #9), and
/// among right-to-left text two inline-blocks or table cells are drawn right
/// to left (CSS Writing Modes 3 §2.4).
#[test]
fn text_a_direction_reorders_is_not_checked() {
    for inner in [
        "example<span dir=\"rtl\">.com</span>",
        "example<span style=\"direction:rtl\">.com</span>",
        "<span dir=\"rtl\"><span style=\"display:inline-block\">.com</span><span style=\"display:inline-block\">example</span></span>",
        "<table style=\"direction:rtl\"><tr><td>.com</td><td>example</td></tr></table>",
    ] {
        assert!(not_checked(&example_net(inner)), "{inner}");
    }
    // A link inside right-to-left text: its inline-blocks are drawn right
    // to left.
    let html = "<p dir=\"rtl\"><a href=\"https://example.net/\"><span style=\"display:inline-block\">.com</span><span style=\"display:inline-block\">example</span></a></p>";
    assert!(not_checked(html));
    let html = "<table dir=\"rtl\"><tr><td><a href=\"https://example.net/\"><table><tr><td>.com</td><td>example</td></tr></table></a></td></tr></table>";
    assert!(not_checked(html));
    // Inline-blocks are neutral to the bidi algorithm wherever they are: a
    // right-to-left character beside them, even an invisible mark, draws
    // them right to left (UAX #9 N1), so beside other text they are never
    // checked.
    for inner in [
        "&#x200F;<span style=\"display:inline-block\">.com</span><span style=\"display:inline-block\">example</span>&#x200F;",
        "<span style=\"display:inline-block\">example</span><span style=\"display:inline-block\">.com</span>",
    ] {
        assert!(not_checked(&example_net(inner)), "{inner}");
    }
    let html = "<p>&#x200F;<a href=\"https://example.net/\"><span style=\"display:inline-block\">.com</span><span style=\"display:inline-block\">example</span></a>&#x200F;</p>";
    assert!(not_checked(html));
    // An isolate is one neutral too (UAX #9 BD8, N1): a `dir` attribute of
    // any value isolates (HTML's UA stylesheet), and right-to-left marks
    // beside two of them draw them right to left (#2303 review).
    for inner in [
        "&#x200F;<span dir=\"ltr\">.com</span><span dir=\"ltr\">example</span>&#x200F;",
        // A table box in an inline box is wrapped in an anonymous
        // `inline-table` (CSS 2.1 §17.2.1), an atomic inline.
        "&#x200F;<span><span style=\"display:table-cell\">.com</span></span><span><span style=\"display:table-cell\">example</span></span>&#x200F;",
        "&#x200F;<span style=\"display:table-cell\">.com</span><span style=\"display:table-cell\">example</span>&#x200F;",
        // Isolate and embedding controls in the text itself, even in one
        // chunk: the marks around them are dropped as invisible.
        "&#x200F;&#x2066;.com&#x2069;&#x2066;example&#x2069;&#x200F;",
        "&#x200F;&#x2067;.com&#x2069;&#x2068;example&#x2069;&#x200F;",
        "&#x202B;.com&#x202C; example",
        "&#x202A;.com&#x202C;&#x202D;example&#x202C;",
    ] {
        assert!(not_checked(&example_net(inner)), "{inner}");
    }
    // Right-to-left marks in the text, in a right-to-left context set
    // around the link, on it, or by an embedding before it: `com.paypal`
    // is drawn `paypal.com` (#2303 self-review).
    for html in [
        "<p dir=\"rtl\"><a href=\"https://example.net/\">com&#x200F;.&#x200F;paypal</a></p>",
        "<p><a dir=\"rtl\" href=\"https://example.net/\">com&#x200F;.&#x200F;paypal</a></p>",
        "<p>&#x202B;<a href=\"https://example.net/\">com&#x200F;.&#x200F;paypal</a>&#x202C;</p>",
        "<p dir=\"rtl\"><a href=\"https://example.net/\">com&#x61C;.&#x61C;paypal</a></p>",
    ] {
        assert!(not_checked(html), "{html}");
    }
    let html = "<p>&#x200F;<a href=\"https://example.net/\"><span dir=\"ltr\">.com</span><span dir=\"ltr\">example</span></a>&#x200F;</p>";
    assert!(not_checked(html));
    // What draws in source order stays checked: a left-to-right block, a
    // `direction:ltr` (no isolate), a table of left-to-right cells (a
    // button table, common in mail), and an isolate around the link.
    for inner in [
        "example<div dir=\"ltr\">.com</div>",
        "example<span style=\"direction:ltr\">.com</span>",
        "<table><tr><td>example</td><td>.com</td></tr></table>",
    ] {
        assert!(!not_checked(&example_net(inner)), "{inner}");
    }
    let html =
        "<p><span dir=\"ltr\">see <a href=\"https://example.net/\">example.com</a></span></p>";
    assert!(!not_checked(html));
    // One inline-block alone is one piece.
    let html = example_net("<span style=\"display:inline-block\">example.com</span>");
    assert!(!not_checked(&html));
    // A float the style undoes, on a table `align` floats.
    let html = example_net(
        ".com<table align=\"left\" style=\"float:none\"><tr><td>example</td></tr></table>",
    );
    assert!(!not_checked(&html));
}
