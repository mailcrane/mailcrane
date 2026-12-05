//! The trailing-quote split on the synthetic fixtures (#1376). The expected
//! parts are written from each fixture's known content.

use mailcrane_mime::{parse_message, split_html_quote, split_plain_quote, ParsedMessage};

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
