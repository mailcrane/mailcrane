//! The trailing-quote split on the synthetic fixtures (#1376). The expected
//! parts are written from each fixture's known content.

use mailcrane_mime::{
    parse_message, sanitize_html, split_html_quote, split_plain_quote, ParsedMessage,
    SanitizeOptions, UnsanitisedHtml,
};

type R = Result<(), Box<dyn std::error::Error>>;

fn load(name: &str) -> Result<ParsedMessage, Box<dyn std::error::Error>> {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    Ok(parse_message(&std::fs::read(&path)?)?)
}

fn plain(name: &str) -> Result<(String, Option<String>), Box<dyn std::error::Error>> {
    let m = load(name)?;
    Ok(split_plain_quote(m.text_plain.as_deref().ok_or("no text")?))
}

fn html(name: &str) -> Result<(String, Option<String>), Box<dyn std::error::Error>> {
    let m = load(name)?;
    let (rest, quote) = split_html_quote(m.text_html.as_ref().ok_or("no HTML")?);
    Ok((
        rest.into_unsanitised_string(),
        quote.map(|q| q.into_unsanitised_string()),
    ))
}

#[test]
fn plain_trailing_quote_folds_with_its_attribution() -> R {
    let (text, quote) = plain("quote-plain-trailing.eml")?;
    assert_eq!(text, "Thanks!");
    let quote = quote.ok_or("folded")?.replace("\r\n", "\n");
    assert_eq!(
        quote,
        "On Tue, 1 Dec 2026, Ben <ben@example.org> wrote:\n> line 1\n>> older line\n>line 3"
    );
    Ok(())
}

#[test]
fn plain_replies_that_are_not_folded() -> R {
    for name in [
        "quote-plain-inline.eml",
        "quote-plain-only.eml",
        "quote-plain-then-signature.eml",
    ] {
        let m = load(name)?;
        let text = m.text_plain.as_deref().ok_or("no text")?;
        assert_eq!(split_plain_quote(text), (text.to_owned(), None), "{name}");
    }
    Ok(())
}

#[test]
fn html_gmail_quote_folds() -> R {
    let (rest, quote) = html("quote-html-gmail.eml")?;
    assert!(
        rest.contains("Thanks!") && rest.contains("track.example.com"),
        "{rest}"
    );
    assert!(!rest.contains("gmail_quote"), "{rest}");
    let quote = quote.ok_or("folded")?;
    assert!(
        quote.contains(r#"<div class="gmail_quote gmail_quote_container">"#),
        "{quote}"
    );
    assert!(
        !quote.contains("Thanks!") && !quote.contains("track.example.com"),
        "{quote}"
    );
    assert!(
        quote.contains("wrote:") && quote.contains("track.example.net"),
        "{quote}"
    );
    assert!(quote.contains("</blockquote></div>"), "{quote}");
    Ok(())
}

#[test]
fn html_apple_cite_folds() -> R {
    let (rest, quote) = html("quote-html-apple-cite.eml")?;
    assert!(rest.contains("Thanks!"), "{rest}");
    assert!(rest.contains("<div><br></div><br></body></html>"), "{rest}");
    let quote = quote.ok_or("folded")?;
    assert!(
        quote.contains(concat!(
            r#"<blockquote type="cite"><div>On 1 Dec 2026, at 09:00, Ben &lt;ben@example.org&gt; wrote:</div>"#,
            r#"<br class="Apple-interchange-newline"><div><div>line 1</div></div></blockquote>"#,
        )),
        "{quote}"
    );
    assert!(!quote.contains("Thanks!"), "{quote}");
    Ok(())
}

#[test]
fn html_thunderbird_folds_with_its_cite_prefix() -> R {
    let (rest, quote) = html("quote-html-thunderbird.eml")?;
    assert!(
        rest.contains("<p>Thanks!</p>") && !rest.contains("moz-cite-prefix"),
        "{rest}"
    );
    let quote = quote.ok_or("folded")?.replace("\r\n", "\n");
    assert!(
        quote.contains(concat!(
            r#"<div class="moz-cite-prefix">On 01/12/2026 09:00, Ben wrote:<br></div>"#,
            "\n",
            r#"<blockquote type="cite" cite="mid:ben-1@example.org">line 1</blockquote>"#,
        )),
        "{quote}"
    );
    assert!(!quote.contains("Thanks!"), "{quote}");
    Ok(())
}

#[test]
fn html_deeply_nested_quote_folds_whole() -> R {
    // 500 levels is under the sanitiser's nesting limit, so it stays HTML
    // and the whole chain folds.
    let (rest, quote) = html("quote-html-nested-500.eml")?;
    assert_eq!(rest.trim_end(), "<p>Thanks!</p>");
    let quote = quote.ok_or("folded")?;
    assert_eq!(quote.matches("<blockquote>").count(), 500);
    assert_eq!(quote.matches("</blockquote>").count(), 500);
    Ok(())
}

#[test]
fn html_too_deep_for_the_sanitiser_is_not_split() -> R {
    // Past the nesting limit the message is shown as plain text, whole.
    let deep = format!(
        "<p>Thanks!</p><blockquote>{}deep{}</blockquote>",
        "<div>".repeat(1100),
        "</div>".repeat(1100)
    );
    let raw = format!("Subject: t\r\nContent-Type: text/html\r\n\r\n{deep}\r\n");
    let m = parse_message(raw.as_bytes())?;
    let source = m.text_html.ok_or("no HTML")?;
    let (rest, quote) = split_html_quote(&source);
    assert_eq!(quote, None);
    assert_eq!(rest, source);
    Ok(())
}

fn unsanitised(html: &str) -> Result<UnsanitisedHtml, Box<dyn std::error::Error>> {
    let raw = format!("Subject: t\r\nContent-Type: text/html\r\n\r\n{html}\r\n");
    parse_message(raw.as_bytes())?
        .text_html
        .ok_or_else(|| "no HTML".into())
}

#[test]
fn the_quote_split_and_the_sanitiser_agree_on_trackers() -> R {
    // #2939: each snippet holds one image, after a quote. The sanitiser
    // removes it as a tracker exactly when the quote split doesn't count it
    // as content, so the quote folds. `want` is worked out by hand (CSS
    // Values 4; 1vw is 3.2 px at the 320 px viewport the lead chose).
    const PIXEL: &str = "https://t.example.net/p.gif";
    let img = |style: &str| format!("<img src=\"{PIXEL}\" style=\"{style}\">");
    let deep = format!("width:{}1px", "calc(".repeat(10_000));
    let cases: Vec<(String, bool)> = vec![
        (img("width:1px"), true),
        (img("width:300px"), false),
        (img("width:0.5vw"), true),
        (img("width:0.6vw"), true),
        (img("width:0.5svw"), true),
        (img("height:0.5lvh"), true),
        (img("width:1vw"), false),
        (img("width:1.1vw"), false),
        (img("width:0.5cqw"), false),
        (
            format!("<div style=\"font-size:0\">{}</div>", img("width:1em")),
            true,
        ),
        (
            format!("<div style=\"font-size:20px\">{}</div>", img("width:1em")),
            false,
        ),
        (
            format!("<div style=\"font-size:0.5svw\">{}</div>", img("width:1em")),
            true,
        ),
        (
            format!("<div style=\"width:2px\">{}</div>", img("width:100%")),
            true,
        ),
        (
            format!("<div style=\"width:300px\">{}</div>", img("width:100%")),
            false,
        ),
        (
            format!("<div style=\"width:0.6svw\">{}</div>", img("width:50%")),
            true,
        ),
        // The style filter drops CSS math, in both: what is left is drawn.
        (img("width:calc(1px*0)"), false),
        (img("width:min(1px,100%)"), false),
        (img("width:clamp(0px,1px,2px)"), false),
        (img("width:-webkit-calc(0px)"), false),
        (img(&deep), false),
        (img("width:1px;width:calc(100px)"), true),
        (img("width:1px;min-width:calc(100px)"), true),
        (
            format!(
                "<div style=\"font-size:0;font-size:calc(1em)\">{}</div>",
                img("width:1em")
            ),
            true,
        ),
        (
            format!(
                "<div style=\"font-size:calc(0px)\">{}</div>",
                img("width:1em")
            ),
            false,
        ),
        // A wrapper hidden by `visibility`, which the image undoes: the
        // sanitiser keeps the wrapper's size (#2939 self-review).
        (
            format!(
                "<div style=\"width:2px;visibility:hidden\">{}</div>",
                img("visibility:visible;width:100%")
            ),
            true,
        ),
        // The `font` shorthand's size, like `font-size`'s, prefixed viewport
        // units too (#2952 review): 0.5svw is 1.6 px.
        (
            format!(
                "<div style=\"font:0.5svw serif\">{}</div>",
                img("width:1em")
            ),
            true,
        ),
        (
            format!(
                "<div style=\"font:bold 0.6vw/2 serif\">{}</div>",
                img("width:1em")
            ),
            true,
        ),
        (
            format!("<div style=\"font:5svw serif\">{}</div>", img("width:1em")),
            false,
        ),
        // A tag the sanitiser strips takes its style with it.
        (
            format!(
                "<x-wrap style=\"font-size:0\">{}</x-wrap>",
                img("width:1em")
            ),
            false,
        ),
        (
            format!("<x-wrap style=\"width:2px\">{}</x-wrap>", img("width:100%")),
            false,
        ),
        // A repeated attribute: the parser keeps only the first copy, so a
        // first copy the style filter drops leaves no style at all, and the
        // second copy is never read (#2939 self-review).
        (
            format!(
                "<div style=\"font-size:calc(1em)\" style=\"font-size:0\">{}</div>",
                img("width:1em")
            ),
            false,
        ),
        (
            format!(
                "<div style=\"font-size:0\" style=\"font-size:20px\">{}</div>",
                img("width:1em")
            ),
            true,
        ),
        (
            format!("<img src=\"{PIXEL}\" style=\"width:calc(1px)\" style=\"width:1px\">"),
            false,
        ),
        // A minimum in a viewport unit is priced at 400 px, as before #2939
        // (#2939 self-review): 0.6vw (2.4 px) holds the image open, 0.5vw
        // (2 px), 0.2vw and 0.1vw don't.
        (img("width:1px;min-width:0.6vw"), false),
        (img("width:1px;min-width:0.1vw"), true),
        (img("width:0.5vw;min-width:0.5vw"), true),
        (img("width:1px;min-width:0.2vw"), true),
        // A minimum in `ex` and its kin is read at its largest, a whole `em`
        // (#2953 review): 0.15cap may be 2.4 px at 16 px.
        (img("width:1px;min-width:0.15cap"), false),
        (img("width:1px;min-width:0.15rex"), false),
        (img("width:1px;min-width:0.1cap"), true),
        // A first copy with no value is an empty one: the later copy is
        // still never read.
        (
            format!(
                "<div style style=\"font-size:0\">{}</div>",
                img("width:1em")
            ),
            false,
        ),
        // `<font size>` is kept; a `size` on a `<div>` is not.
        (
            format!("<font size=\"1\">{}</font>", img("width:0.15em")),
            true,
        ),
        (
            format!("<div size=\"1\">{}</div>", img("width:0.15em")),
            false,
        ),
        // A formatting element `</div>` closes stays active: html5ever
        // rebuilds it before the image, which then sits in a `font-size:0`
        // font (#2954; HTML 13.2.4.3).
        (
            format!(
                "<div><font style=\"font-size:0\"></div>{}",
                img("width:1em")
            ),
            true,
        ),
        (
            format!(
                "<p><font style=\"font-size:0\"><div>{}</div>",
                img("width:1em")
            ),
            true,
        ),
        (
            format!(
                "<div><font style=\"font-size:0\"></div><table><tr><td></td></tr></table>{}",
                img("width:1em")
            ),
            true,
        ),
        // A misnested end tag closes the formatting elements above its
        // own, which stay active (the adoption agency, HTML 13.2.6.4.7).
        (
            format!("<b><i style=\"font-size:0\"></b>{}", img("width:1em")),
            true,
        ),
        (
            format!("<i style=\"font-size:0\"><b></i>{}", img("width:1em")),
            false,
        ),
        // A second `<a>` drops the first from the list.
        (
            format!(
                "<div><a style=\"font-size:0\"></div><a>{}</a>",
                img("width:1em")
            ),
            false,
        ),
        // A marker: what's active outside a cell isn't rebuilt in it.
        (
            format!(
                "<div><font style=\"font-size:0\"></div><table><tr><td>{}</td></tr></table>",
                img("width:1em")
            ),
            false,
        ),
        // Noah's Ark: of four like elements, only the last three are kept
        // (0.55em three times is 2.66 px, four times 1.46 px); a fourth
        // that differs keeps all four.
        (
            format!(
                "<div>{}</div>{}",
                "<font style=\"font-size:0.55em\">".repeat(4),
                img("width:1em")
            ),
            false,
        ),
        (
            format!(
                "<div>{}<font style=\"font-size:0.55em\" color=\"red\"></div>{}",
                "<font style=\"font-size:0.55em\">".repeat(3),
                img("width:1em")
            ),
            true,
        ),
        // `<hgroup>`, `<search>` and `<summary>` close an open `<p>`, so the
        // image is out of its zero font (#2978; HTML 13.2.6.4.7).
        (
            format!(
                "<p style=\"font-size:0\"><hgroup>{}</hgroup>",
                img("width:1em")
            ),
            false,
        ),
        (
            format!(
                "<p style=\"font-size:0\"><search>{}</search>",
                img("width:1em")
            ),
            false,
        ),
        (
            format!(
                "<p style=\"font-size:0\"><SUMMARY>{}</SUMMARY>",
                img("width:1em")
            ),
            false,
        ),
        (
            format!(
                "<p style=\"font-size:0\"><b><hgroup>{}</hgroup>",
                img("width:1em")
            ),
            false,
        ),
        // A heading closes the `<p>` and then the heading the `<p>` was in.
        (
            format!("<h1 style=\"font-size:0\"><p><h2>{}", img("width:1em")),
            false,
        ),
        (
            format!("<h3 style=\"font-size:0\"><p><h4>{}", img("width:1em")),
            false,
        ),
        (
            format!("<h1 style=\"font-size:0\"><p><h1>{}", img("width:1em")),
            false,
        ),
        // Not the heading when the `<p>` wasn't right in it.
        (
            format!(
                "<h1 style=\"font-size:0\"><span><p><h2>{}",
                img("width:1em")
            ),
            true,
        ),
        // The other `<p>` closers the split doesn't follow: it declines to
        // size, and the sanitiser draws the image out of the zero font.
        (
            format!("<p style=\"font-size:0\"><li>{}", img("width:1em")),
            false,
        ),
        (
            format!("<p style=\"font-size:0\"><dd>{}", img("width:1em")),
            false,
        ),
        (
            format!("<p style=\"font-size:0\"><listing>{}", img("width:1em")),
            false,
        ),
    ];
    let opts = SanitizeOptions {
        allow_remote_content: true,
        cid_url: |id| format!("mailcrane-cid://msg-1/{id}"),
    };
    for (snippet, want) in &cases {
        let sanitised = sanitize_html(&unsanitised(snippet)?, &opts);
        assert_eq!(
            sanitised.trackers_removed == 1,
            *want,
            "sanitiser: {snippet}"
        );
        let message = unsanitised(&format!("<p>Thanks</p><blockquote>q</blockquote>{snippet}"))?;
        let (_, quote) = split_html_quote(&message);
        assert_eq!(quote.is_some(), *want, "quote split: {snippet}");
    }
    Ok(())
}

#[test]
fn the_quote_never_sizes_the_image_after_it() -> R {
    // #2979 review: the shown part leaves the quote out, so html5ever never
    // reads the formatting elements the quote opens, closes or drops. An
    // image after the quote is sized as the sanitiser sizes it in that part,
    // and the quote folds only when the sanitiser removes the image there.
    // Each message holds one image, after the quote; `want`: the sanitiser
    // removes it from the shown part, so the quote folds.
    const IMG: &str = "<img src=\"https://t.example.com/o.gif\" style=\"width:1em\">";
    const SMALL: &str = "<img src=\"https://t.example.com/o.gif\" style=\"width:0.1em\">";
    const TINY: &str = "<img src=\"https://t.example.com/o.gif\" style=\"width:0.03em\">";
    let cases: Vec<(String, bool)> = vec![
        // A font the quote's end tag closes stays active, but only there.
        (
            format!("<p>New</p><blockquote>q<font style=\"font-size:0\"></blockquote>{IMG}"),
            false,
        ),
        // The same from the attribution's `</p>`.
        (
            format!(
                "<p>New</p><p>Ben wrote:<font style=\"font-size:0\"></p>\
                 <blockquote>q</blockquote>{IMG}"
            ),
            false,
        ),
        // A `</font>` in the quote drops a font opened before it: the
        // adoption agency on its copy, or on the closed entry itself.
        (
            format!(
                "<p>New<font style=\"font-size:100px\"></p>\
                 <blockquote>q</font></blockquote>{SMALL}"
            ),
            false,
        ),
        (
            format!(
                "<p>New<font style=\"font-size:100px\"></p>\
                 <blockquote></font>q</blockquote>{SMALL}"
            ),
            false,
        ),
        // Noah's Ark: a fourth like font in the quote drops the first of
        // three opened before it, and its `</font>` drops itself (two 2em
        // fonts size the image at 1.92 px, three at 3.84 px).
        (
            format!(
                "<p>New{}</p><blockquote><font style=\"font-size:2em\">q</font>\
                 </blockquote>{TINY}",
                "<font style=\"font-size:2em\">".repeat(3)
            ),
            false,
        ),
        // A font rebuilt after the quote sizes the image in both. (One
        // active before the quote styles the quote too: it isn't split.)
        (
            format!(
                "<p>New</p><blockquote>q</blockquote>\
                 <div><font style=\"font-size:0\"></div>{IMG}"
            ),
            true,
        ),
    ];
    let opts = SanitizeOptions {
        allow_remote_content: true,
        cid_url: |id| format!("mailcrane-cid://msg-1/{id}"),
    };
    let mut wrong = Vec::new();
    for (message, want) in &cases {
        let (rest, quote) = split_html_quote(&unsanitised(message)?);
        let folds = quote.is_some();
        // Unsplit, `rest` is the whole message: the image's sizing in the
        // shown part is still the one to check.
        let shown = if folds {
            rest.into_unsanitised_string()
        } else {
            let at = message.find("<blockquote").ok_or("no quote")?;
            let end = message.find("</blockquote>").ok_or("no quote end")? + "</blockquote>".len();
            let before = message.get(..at).ok_or("bad range")?;
            let before = before
                .rfind("<p>Ben")
                .map_or(before, |a| before.get(..a).unwrap_or(before));
            format!("{before}{}", message.get(end..).ok_or("bad range")?)
        };
        let removed = sanitize_html(&unsanitised(&shown)?, &opts).trackers_removed == 1;
        assert_eq!(removed, *want, "sanitiser on the shown part: {shown}");
        if folds != *want {
            wrong.push(message.as_str());
        }
    }
    assert!(wrong.is_empty(), "quote split: {wrong:#?}");
    Ok(())
}

#[test]
fn the_quote_split_and_the_sanitiser_agree_on_hidden_content() -> R {
    // #2961: what follows the quote is content only when the sanitiser
    // shows it. Each case is `(before, after, folds)`: the message is
    // `{before}<p>Thanks</p><blockquote>q</blockquote>{after}`, and `folds`,
    // worked out by hand, says the sanitiser shows nothing of `after` (no
    // `MARK`, no image), so the quote folds.
    let cases: &[(&str, &str, bool)] = &[
        (
            "",
            "<div style=\"display:none\"><img src=\"cid:x\"></div>",
            true,
        ),
        ("", "<div style=\"display:none\"><p>MARK</p></div>", true),
        (
            "",
            "<div style=\"display: none !important\">MARK</div>",
            true,
        ),
        ("", "<div style=\"DISPLAY:NONE\">MARK</div>", true),
        (
            "",
            "<div style=\"display:none\">\u{645}\u{631}\u{62d}\u{628}\u{627}</div>",
            true,
        ),
        ("", "<span style=\"opacity:0\">MARK</span>", true),
        (
            "",
            "<div style=\"height:0;overflow:hidden\">MARK</div>",
            true,
        ),
        // Only the first `style` counts, as html5ever keeps only that one.
        (
            "",
            "<div style=\"color:red\" style=\"display:none\">MARK</div>",
            false,
        ),
        // Hidden by `visibility`, which a descendant anywhere may undo.
        ("", "<div style=\"visibility:hidden\">MARK</div>", true),
        (
            "",
            "<div style=\"visibility:hidden\"><span style=\"visibility:visible\">MARK</span></div>",
            false,
        ),
        (
            "<p style=\"visibility:visible\">Hi</p>",
            "<div style=\"visibility:hidden\">MARK</div>",
            false,
        ),
        (
            "",
            "<style>p{visibility:visible}</style><div style=\"visibility:hidden\">MARK</div>",
            true,
        ),
        // A table part or list item hidden but by `display:none` holds its
        // place, and its content shows.
        (
            "",
            "<table><tr><td style=\"display:none\">MARK</td></tr></table>",
            true,
        ),
        (
            "",
            "<table><tr><td style=\"visibility:hidden\">MARK</td></tr></table>",
            false,
        ),
        ("", "<ul><li style=\"display:none\">MARK</li></ul>", true),
        ("", "<ul><li style=\"opacity:0\">MARK</li></ul>", false),
        // html5ever moves text out of the table part that hides it.
        (
            "",
            "<table><tr style=\"display:none\">MARK</tr></table>",
            false,
        ),
        (
            "",
            "<table style=\"display:none\"><tr>MARK</tr></table>",
            false,
        ),
        // A wrapper of the table still hides it.
        (
            "",
            "<div style=\"display:none\"><table><tr>MARK</tr></table></div>",
            true,
        ),
        // And out of a `<colgroup>`, which it closes first, with any tag
        // but `<col>` (#2999 review).
        (
            "",
            "<table><colgroup style=\"display:none\">MARK</colgroup></table>",
            false,
        ),
        (
            "",
            "<table><colgroup style=\"display:none\"><div>MARK</div></colgroup></table>",
            false,
        ),
        // The sanitiser drops the `hidden` attribute and the style of an
        // element it strips, and shows what's in them.
        ("", "<div hidden>MARK</div>", false),
        ("", "<section style=\"display:none\">MARK</section>", false),
        // Removed with everything in them.
        ("", "<svg><text>MARK</text></svg>", true),
        ("", "<math><mi>MARK</mi></math>", true),
        ("", "<video>MARK</video>", true),
        ("", "<audio>MARK</audio>", true),
        ("", "<object>MARK</object>", true),
        ("", "<applet>MARK</applet>", true),
        ("", "<embed>", true),
        ("", "<template>MARK</template>", true),
        ("", "<noscript>MARK</noscript>", true),
        ("", "<iframe>MARK</iframe>", true),
        ("", "<title>MARK</title>", true),
        ("", "<xmp>MARK</xmp>", true),
        ("", "<plaintext>MARK", true),
        ("", "<noframes>MARK</noframes>", true),
        // Stripped, with their text kept.
        ("", "<noembed>MARK</noembed>", false),
        ("", "<textarea>MARK</textarea>", false),
        ("", "<canvas>MARK</canvas>", false),
        ("", "<canvas></canvas><input>", true),
        ("", "<picture><img src=\"cid:x\"></picture>", false),
        // html5ever ignores these start tags in the body: what's in them shows.
        ("", "<head>MARK", false),
        // `<search>` doesn't stop html5ever closing the `<li>` (#2961 review).
        (
            "",
            "<ul><li><div style=\"display:none\"><search><li>MARK",
            false,
        ),
        ("", "<head><title>x</title></head>", true),
        ("", "<frameset>MARK", false),
        // An ignored `<head>` or `<frameset>` doesn't stop the next `<li>`
        // closing the hidden one, nor the next heading the hidden heading
        // (#2999 review).
        (
            "",
            "<ul><li style=\"display:none\">a<head><li>MARK</li></ul>",
            false,
        ),
        (
            "",
            "<ul><li style=\"display:none\">a<frameset><li>MARK</li></ul>",
            false,
        ),
        ("", "<h1 style=\"display:none\">a<head><h2>MARK", false),
        ("", "<h1 style=\"display:none\">a<frameset><h2>MARK", false),
        (
            "",
            "<select><option style=\"display:none\">a<head><option>MARK</select>",
            false,
        ),
        // Where html5ever moves what the split would have hidden.
        ("", "<ul><li style=\"display:none\">a<li>MARK", false),
        ("", "<svg><p>MARK</p></svg>", false),
        // A self-closing `<svg/>` holds nothing.
        ("", "<svg width=\"16\"/> MARK", false),
        ("", "<math/><a>MARK</a>", false),
        (
            "",
            "<ruby><p style=\"display:none\">a<rt>MARK</rt></ruby>",
            false,
        ),
    ];
    let opts = SanitizeOptions {
        allow_remote_content: true,
        cid_url: |id| format!("mailcrane-cid://msg-1/{id}"),
    };
    let mut wrong = Vec::new();
    for (before, after, folds) in cases {
        let message = format!("{before}<p>Thanks</p><blockquote>q</blockquote>{after}");
        let html = sanitize_html(&unsanitised(&message)?, &opts).html;
        let shown = html.contains("MARK") || html.contains("<img");
        assert_eq!(!shown, *folds, "sanitiser: {message} gave {html}");
        if split_html_quote(&unsanitised(&message)?).1.is_some() != *folds {
            wrong.push(message);
        }
    }
    assert!(wrong.is_empty(), "quote split: {wrong:#?}");
    // Where the split can't read a style as the sanitiser does, it never
    // folds over shown content; here the sanitiser hides it all the same.
    let message = "<p>Thanks</p><blockquote>q</blockquote>\
                   <div style=\"&#100;isplay:none\">MARK</div>";
    let html = sanitize_html(&unsanitised(message)?, &opts).html;
    assert!(!html.contains("MARK"), "sanitiser: {message} gave {html}");
    assert!(
        split_html_quote(&unsanitised(message)?).1.is_none(),
        "{message}"
    );
    Ok(())
}

#[test]
fn stray_text_in_a_table_that_hides_nothing_keeps_the_split() -> R {
    // #2999 review: html5ever moves text between cells out of the table,
    // which only matters where a table part hides it; elsewhere the quote
    // after the table still folds, as before #2961.
    let message = unsanitised(
        "<table><tr><td>Web</td> | <td>Phone</td></tr></table><blockquote>q</blockquote>",
    )?;
    let (rest, quote) = split_html_quote(&message);
    let quote = quote.ok_or("the quote doesn't fold")?;
    assert_eq!(
        rest.into_unsanitised_string().trim_end(),
        "<table><tr><td>Web</td> | <td>Phone</td></tr></table>"
    );
    assert_eq!(
        quote.into_unsanitised_string().trim_end(),
        "<blockquote>q</blockquote>"
    );
    Ok(())
}

#[test]
fn where_the_split_cant_follow_html5ever_it_never_folds_a_kept_image() -> R {
    // #2953 review: html5ever closes, moves and ignores elements a plain
    // stack keeps (an implied `</li>`, a `</span>` under a `<div>`, text
    // after `</body>`, a table's foster-parenting). From there the split
    // prices images with no ancestors, so it never folds the quote over an
    // image the sanitiser keeps. `true`: the image is tiny whatever its
    // ancestors, and both still agree it's a tracker.
    const IMG: &str = "<img src=\"https://t.example.net/p.gif\" style=\"width:1em\">";
    const PCT: &str = "<img src=\"https://t.example.net/p.gif\" style=\"width:0.5%\">";
    const PIXEL: &str = "<img src=\"https://t.example.net/p.gif\" width=\"1\" height=\"1\">";
    let cases: Vec<(String, bool)> = vec![
        (format!("<ul><li style=\"font-size:0\"><li>{IMG}"), false),
        (format!("<dl><dt style=\"font-size:0\"><dd>{IMG}"), false),
        (
            format!("<div style=\"font-size:0\"><span style=\"font-size:20px\"><div></span>{IMG}"),
            false,
        ),
        (format!("<div style=\"width:1000px\"><p></body>{PCT}"), false),
        (
            format!("<h2 style=\"font-size:0\"><span></h1>{IMG}"),
            false,
        ),
        (format!("<basefont style=\"font-size:0\">{IMG}"), false),
        (
            format!("<div style=\"font-size:0\"><table><tr><td>x</td></tr>{IMG}</table></div>"),
            false,
        ),
        (
            format!("<table style=\"font-size:0\"><tr style=\"font-size:0\">{IMG}<td>x</td></tr></table>"),
            false,
        ),
        (
            format!("<p style=\"font-size:0\"><span><div>{IMG}</div></span></p>"),
            false,
        ),
        (format!("<svg><g style=\"font-size:0\"><span>{IMG}</span></g></svg>"), false),
        (
            "<body style=\"font-size:100px\">\
             <img src=\"https://t.example.net/p.gif\" style=\"width:0.1em\">"
                .to_owned(),
            false,
        ),
        // A block above a formatting element its end tag closes: html5ever
        // moves a copy of it into the block (#2954).
        (
            format!("<b style=\"font-size:0\"><div></b>{IMG}"),
            false,
        ),
        (
            format!("<div><font style=\"font-size:0\"></div><svg>{IMG}</svg>"),
            false,
        ),
        (format!("<ul><li style=\"font-size:0\"><li>{PIXEL}"), true),
        (format!("<div style=\"width:1000px\"><p></body>{PIXEL}"), true),
    ];
    let opts = SanitizeOptions {
        allow_remote_content: true,
        cid_url: |id| format!("mailcrane-cid://msg-1/{id}"),
    };
    for (snippet, tiny) in &cases {
        let removed = sanitize_html(&unsanitised(snippet)?, &opts).trackers_removed == 1;
        let message = unsanitised(&format!("<p>Thanks</p><blockquote>q</blockquote>{snippet}"))?;
        let folds = split_html_quote(&message).1.is_some();
        assert!(!folds || removed, "folds over a kept image: {snippet}");
        if *tiny {
            assert!(removed && folds, "a tiny image: {snippet}");
        }
    }
    // A body style that sets no size changes nothing: an `em` tracker in a
    // `font-size:0` wrapper still folds the quote (#2953 self-review).
    let message = unsanitised(&format!(
        "<body style=\"margin:0;padding:0\"><p>Thanks</p><blockquote>q</blockquote>\
         <div style=\"font-size:0\">{IMG}</div>"
    ))?;
    assert!(split_html_quote(&message).1.is_some());
    Ok(())
}

#[test]
fn em_sized_trackers_and_misnested_images_on_fixtures() -> R {
    // #2953 review: `quote-html-em-tracker.eml` ends with a `width:1em`
    // pixel in a `font-size:0` wrapper, which both the split and the
    // sanitiser take for a tracker, so the quote folds.
    // `quote-html-misnested-image.eml` ends with a `width:1em` photo in an
    // `<li>` html5ever closes before it: the sanitiser keeps it at 16 px, so
    // the quote must not fold over it.
    let opts = SanitizeOptions {
        allow_remote_content: true,
        cid_url: |id| format!("mailcrane-cid://msg-1/{id}"),
    };
    let tracker = load("quote-html-em-tracker.eml")?;
    let source = tracker.text_html.as_ref().ok_or("no HTML")?;
    assert_eq!(sanitize_html(source, &opts).trackers_removed, 1);
    let (_, quote) = html("quote-html-em-tracker.eml")?;
    assert!(quote.ok_or("folded")?.contains("line 1"));

    let photo = load("quote-html-misnested-image.eml")?;
    let source = photo.text_html.as_ref().ok_or("no HTML")?;
    assert_eq!(sanitize_html(source, &opts).trackers_removed, 0);
    assert_eq!(html("quote-html-misnested-image.eml")?.1, None);
    Ok(())
}
