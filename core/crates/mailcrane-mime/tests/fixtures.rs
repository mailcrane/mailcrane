//! Parses each synthetic fixture in `tests/fixtures/mime/` and checks the
//! fields.

use mailcrane_mime::{is_bidi_control, parse_message, strip_bidi, Disposition, ParsedMessage};

type R = Result<(), Box<dyn std::error::Error>>;

fn load(name: &str) -> Result<ParsedMessage, Box<dyn std::error::Error>> {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let bytes = std::fs::read(&path)?;
    Ok(parse_message(&bytes)?)
}

fn plain(m: &ParsedMessage) -> &str {
    m.text_plain.as_deref().unwrap_or_default()
}

fn html(m: &ParsedMessage) -> &str {
    m.text_html
        .as_ref()
        .map(|h| h.as_unsanitised_str())
        .unwrap_or_default()
}

#[test]
fn plain_ascii() -> R {
    let m = load("plain-ascii.eml")?;
    assert_eq!(m.subject.as_deref(), Some("Plain hello"));
    assert_eq!(m.from[0].email, "ann@example.org");
    assert_eq!(m.from[0].name.as_deref(), Some("Ann Example"));
    assert_eq!(m.to[0].email, "bob@example.com");
    assert_eq!(m.message_id.as_deref(), Some("plain@example.org"));
    assert_eq!(m.date, Some(1_772_445_600));
    assert!(plain(&m).starts_with("Hello Bob,"));
    assert!(m.text_html.is_none());
    assert_eq!(m.snippet, "Hello Bob, See you at lunch.");
    assert!(m.attachments.is_empty());
    Ok(())
}

#[test]
fn utf8_body() -> R {
    let m = load("utf8-body.eml")?;
    assert_eq!(plain(&m).trim(), "Grüße, café ☕");
    Ok(())
}

#[test]
fn iso_8859_1() -> R {
    let m = load("iso-8859-1.eml")?;
    assert_eq!(plain(&m).trim(), "café naïve");
    Ok(())
}

#[test]
fn windows_1252() -> R {
    let m = load("windows-1252.eml")?;
    assert_eq!(plain(&m).trim(), "price € 5 “quoted”");
    Ok(())
}

#[test]
fn shift_jis() -> R {
    let m = load("shift-jis.eml")?;
    assert_eq!(plain(&m).trim(), "こんにちは");
    Ok(())
}

#[test]
fn encoded_word_subject_b_and_q() -> R {
    let m = load("encoded-word-subject.eml")?;
    assert_eq!(m.subject.as_deref(), Some("Hello wörld and café time"));
    Ok(())
}

#[test]
fn encoded_display_names() -> R {
    let m = load("encoded-display-names.eml")?;
    assert_eq!(m.from[0].name.as_deref(), Some("Åsa Åndersson"));
    assert_eq!(m.from[0].email, "asa@example.org");
    assert_eq!(m.to.len(), 2);
    assert_eq!(m.to[0].name.as_deref(), Some("Jürgen Müller"));
    assert_eq!(m.to[1].name.as_deref(), Some("Plain, Name"));
    assert_eq!(m.to[1].email, "pn@example.net");
    Ok(())
}

#[test]
fn multipart_alternative() -> R {
    let m = load("multipart-alternative.eml")?;
    assert_eq!(plain(&m).trim(), "Plain version");
    assert_eq!(html(&m).trim(), "<p>HTML <b>version</b></p>");
    assert!(m.attachments.is_empty());
    Ok(())
}

#[test]
fn multipart_mixed_with_pdf() -> R {
    let m = load("multipart-mixed-pdf.eml")?;
    assert_eq!(plain(&m).trim(), "Please see the attached report.");
    assert_eq!(m.attachments.len(), 1);
    let a = &m.attachments[0];
    assert_eq!(a.filename.as_deref(), Some("report.pdf"));
    assert_eq!(a.mime_type, "application/pdf");
    assert_eq!(a.size, 31);
    assert_eq!(a.disposition, Disposition::Attachment);
    assert!(a.content_id.is_none());
    Ok(())
}

#[test]
fn multipart_related_inline_cid() -> R {
    let m = load("multipart-related-cid.eml")?;
    assert!(html(&m).contains("cid:logo@example.org"));
    assert_eq!(m.attachments.len(), 1);
    let a = &m.attachments[0];
    assert_eq!(a.content_id.as_deref(), Some("logo@example.org"));
    assert_eq!(a.mime_type, "image/png");
    assert_eq!(a.disposition, Disposition::Inline);
    assert_eq!(a.size, 8);
    Ok(())
}

#[test]
fn nested_rfc822() -> R {
    let m = load("nested-rfc822.eml")?;
    assert_eq!(m.subject.as_deref(), Some("Fwd: inner"));
    assert_eq!(plain(&m).trim(), "Forwarding this.");
    assert_eq!(m.attachments.len(), 1);
    assert_eq!(m.attachments[0].mime_type, "message/rfc822");
    assert_eq!(m.attachments[0].filename.as_deref(), Some("inner.eml"));
    assert!(!plain(&m).contains("Inner body"));
    Ok(())
}

#[test]
fn rfc2231_file_name() -> R {
    let m = load("rfc2231-filename.eml")?;
    assert_eq!(m.attachments.len(), 1);
    assert_eq!(
        m.attachments[0].filename.as_deref(),
        Some("naïve résumé.txt")
    );
    assert_eq!(m.attachments[0].size, 5);
    Ok(())
}

#[test]
fn missing_closing_boundary() -> R {
    let m = load("missing-closing-boundary.eml")?;
    assert!(plain(&m).contains("The closing boundary never arrives."));
    assert_eq!(m.attachments.len(), 1);
    assert_eq!(m.attachments[0].filename.as_deref(), Some("more.txt"));
    Ok(())
}

#[test]
fn no_content_type() -> R {
    let m = load("no-content-type.eml")?;
    assert_eq!(plain(&m).trim(), "Just a body with no MIME headers.");
    assert!(m.text_html.is_none());
    Ok(())
}

#[test]
fn header_line_over_998_characters() -> R {
    let m = load("long-header-line.eml")?;
    assert_eq!(m.subject.as_deref().map(str::len), Some(1100));
    assert_eq!(m.to.len(), 80);
    assert_eq!(m.to[79].email, "user79@example.com");
    Ok(())
}

#[test]
fn header_injection_is_neutralised() -> R {
    let m = load("header-injection.eml")?;
    let subject = m.subject.unwrap_or_default();
    assert!(subject.starts_with("Hi"));
    assert!(!subject.contains(['\r', '\n', '\0']));
    for a in m.from.iter().chain(&m.to) {
        assert!(!a.email.contains(['\r', '\n', '\0']));
        assert!(!a
            .name
            .clone()
            .unwrap_or_default()
            .contains(['\r', '\n', '\0']));
    }
    Ok(())
}

#[test]
fn html_only_gets_derived_text() -> R {
    let m = load("html-only.eml")?;
    assert!(html(&m).contains("<script>"));
    let text = plain(&m);
    assert!(text.contains("HTML here"));
    assert!(!text.contains("alert"));
    assert!(m.snippet.starts_with("Only"));
    Ok(())
}

#[test]
fn debug_output_hides_html() -> R {
    let m = load("html-only.eml")?;
    assert!(!format!("{m:?}").contains("alert"));
    Ok(())
}

#[test]
fn inline_part_by_content_id() -> R {
    let path = format!(
        "{}/../../../tests/fixtures/mime/multipart-related-cid.eml",
        env!("CARGO_MANIFEST_DIR")
    );
    let bytes = std::fs::read(&path)?;
    let part = mailcrane_mime::inline_part(&bytes, "logo@example.org")?.ok_or("no part")?;
    assert_eq!(part.mime_type, "image/png");
    // The base64 body decodes to the 8-byte PNG signature.
    assert_eq!(part.bytes, b"\x89PNG\r\n\x1a\n");
    assert_eq!(
        mailcrane_mime::inline_part(&bytes, "other@example.org")?,
        None
    );
    assert_eq!(mailcrane_mime::inline_part(&bytes, "")?, None);
    // Angle brackets are not part of the id.
    assert_eq!(
        mailcrane_mime::inline_part(&bytes, "<logo@example.org>")?,
        None
    );
    Ok(())
}

/// #1372 and #1377: every attachment, and every `cid:` image, from one
/// parse each, the same as the per-part calls.
#[test]
fn attachments_and_cid_images_in_one_pass() -> R {
    let path = format!(
        "{}/../../../tests/fixtures/mime/attachments-and-cid-images.eml",
        env!("CARGO_MANIFEST_DIR")
    );
    let bytes = std::fs::read(&path)?;

    let attached = mailcrane_mime::attachments_of(&bytes)?;
    let names: Vec<_> = attached
        .iter()
        .map(|a| (a.filename.as_deref(), a.mime_type.as_str()))
        .collect();
    // The inline images are left out; two parts may share a name, and a
    // part with no name stays `None`.
    assert_eq!(
        names,
        [
            (Some("report.pdf"), "application/pdf"),
            (None, "application/zip"),
            (Some("report.pdf"), "text/plain"),
        ]
    );
    assert_eq!(attached[0].bytes, b"%PDF-");
    assert_eq!(attached[1].bytes, b"PK\x03\x04");

    let images = mailcrane_mime::inline_parts(&bytes)?;
    let ids: Vec<_> = images.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["logo@example.org", "dot@example.org"]);
    // The first of the two parts with the same id wins, as in `inline_part`.
    for (id, part) in &images {
        assert_eq!(
            mailcrane_mime::inline_part(&bytes, id)?.as_ref(),
            Some(part)
        );
    }
    assert_eq!(images[0].1.bytes, b"\x89PNG\r\n\x1a\n");
    assert_eq!(images[1].1.mime_type, "image/gif");
    assert_eq!(images[1].1.bytes, b"GIF89a");
    Ok(())
}

/// #1377 review: a photo attached with a Content-ID (as Apple Mail sends
/// it) that is over the per-part cap is listed without bytes, and the small
/// logo after it is still decoded. The caps are scaled down to the fixture.
#[test]
fn capped_cid_images_leave_out_the_large_photo() -> R {
    let path = format!(
        "{}/../../../tests/fixtures/mime/inline-cid-large-and-small.eml",
        env!("CARGO_MANIFEST_DIR")
    );
    let bytes = std::fs::read(&path)?;

    let capped = mailcrane_mime::inline_parts_capped(&bytes, |_| true, 64, 1024)?;
    let got: Vec<_> = capped
        .iter()
        .map(|p| {
            (
                p.content_id.as_str(),
                p.mime_type.as_str(),
                p.bytes.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("photo@example.org", "image/jpeg", None),
            (
                "logo@example.org",
                "image/png",
                Some(&b"\x89PNG\r\n\x1a\n"[..])
            ),
        ]
    );
    // The photo left out is still there to read alone.
    let photo = mailcrane_mime::inline_part(&bytes, "photo@example.org")?.ok_or("no photo")?;
    assert_eq!(photo.bytes.len(), 120);
    assert!(photo.bytes.starts_with(b"\xff\xd8\xff"));
    Ok(())
}

#[test]
fn inline_part_enforces_the_size_limit() {
    let huge = vec![b'a'; mailcrane_mime::limits::MAX_INPUT_BYTES + 1];
    assert_eq!(
        mailcrane_mime::inline_part(&huge, "x@example.org"),
        Err(mailcrane_mime::MimeError::TooLarge)
    );
}

#[test]
fn bidi_subject_and_attachment_name() -> R {
    // #315: the parser keeps what was sent; strip_bidi gives the logical
    // order the apps show.
    let m = load("bidi-subject-attachment.eml")?;
    let subject = m.subject.as_deref().unwrap_or_default();
    for c in ['\u{202e}', '\u{202d}', '\u{2067}', '\u{2068}', '\u{2069}'] {
        assert!(subject.contains(c), "{:04X} in the fixture", u32::from(c));
    }
    assert_eq!(strip_bidi(subject), "Invoice fdp.exe for March 2026 paid");
    let name = m.attachments[0].filename.as_deref().unwrap_or_default();
    assert!(name.chars().any(is_bidi_control));
    assert_eq!(strip_bidi(name), "invoicefdp.exe");
    Ok(())
}

#[test]
fn rtl_hard_wrapped_paragraph_keeps_its_lines() -> R {
    // #1867: the app decides a plain body's direction per block of lines,
    // so the parser must hand over the hard-wrapped lines as sent, the
    // second starting with a Latin word and the third with a number.
    let m = load("rtl-hard-wrapped.eml")?;
    let lines: Vec<&str> = plain(&m).lines().collect();
    assert!(lines.len() >= 5, "{lines:?}");
    assert!(lines[0].starts_with("مرحبا"));
    assert!(lines[1].starts_with("Mailcrane "));
    assert!(lines[2].starts_with("2026 "));
    assert!(lines[3].trim().is_empty());
    assert!(lines[4].starts_with("This English"));
    Ok(())
}

#[test]
fn rtl_wrapped_qa_messages_keep_their_lines() -> R {
    // #1867: QA delivers these for the PR's device cases 3 to 6, so each
    // must reach the reader with its lines as sent.
    let long = "This English paragraph was sent without wrapping and mentions عربي once, "
        .repeat(6)
        .trim_end()
        .to_owned();
    let cases: [(&str, &str, Vec<&str>); 4] = [
        (
            "case3-ordinary-english.eml",
            "1867 case 3: ordinary English",
            vec![
                "Hello Ann,",
                "",
                "Thanks for the notes.",
                "See you on Monday.",
            ],
        ),
        (
            "case4-two-short-lines.eml",
            "1867 case 4: two short lines",
            vec!["Office closed on Friday.", "المكتب مغلق يوم الجمعة."],
        ),
        (
            "case5-sentence-and-translation.eml",
            "1867 case 5: sentence and translation",
            vec![
                "Your verification code is 123456 and expires soon.",
                "رمز التحقق الخاص بك هو 123456 وتنتهي صلاحيته قريبا.",
            ],
        ),
        (
            "case6-long-unwrapped-line.eml",
            "1867 case 6: long unwrapped English line",
            vec!["مرحبا، هذه رسالة تجريبية مكتوبة باللغة العربية", &long],
        ),
    ];
    for (name, subject, want) in cases {
        let m = load(&format!("rtl-wrapped-qa/{name}"))?;
        assert_eq!(m.subject.as_deref(), Some(subject), "{name}");
        let lines: Vec<&str> = plain(&m).lines().collect();
        assert_eq!(lines, want, "{name}");
    }
    Ok(())
}

/// #391: in an HTML-only message, block boundaries (headings, paragraphs,
/// `<br>`, list items, table cells, quotes) become one space in the
/// snippet, even with no whitespace between the tags; inline tags (`b`,
/// `a`, `span`) add none.
#[test]
fn html_blocks_are_separated_in_the_snippet() -> R {
    let m = load("html-blocks.eml")?;
    assert_eq!(
        m.snippet,
        "New people to discover Suggested accounts based on your contacts \
         Line one Line two Line three First Second Cell A Cell B Head C \
         Quoted Examples stay one word Acme Hello Sale Today"
    );
    Ok(())
}

/// #460: in an HTML-only message, a `<br>` that only ends a paragraph adds
/// no blank line to `text_plain`, a blank paragraph keeps its one, and
/// `<pre>` keeps its lines and indentation. The snippet collapses it all.
#[test]
fn paragraph_final_breaks_and_pre_in_the_text() -> R {
    let m = load("html-br-pre.eml")?;
    assert_eq!(
        m.text_plain.as_deref(),
        Some(
            "Hi Bob,\n\
             the build failed:\n\
             error: linking failed\n  at step 3\n\texit code 1\n\
             \n\
             Thanks"
        )
    );
    assert_eq!(
        m.snippet,
        "Hi Bob, the build failed: error: linking failed at step 3 exit code 1 Thanks"
    );
    Ok(())
}

/// #446: in an HTML-only message, `text_plain` (the body of a draft opened
/// from the server and the reply quote) keeps one line per block and per
/// `<br>`; inline tags join as before. The snippet is unchanged (#391).
#[test]
fn html_blocks_are_lines_in_the_text() -> R {
    let m = load("html-blocks.eml")?;
    assert_eq!(
        m.text_plain.as_deref(),
        Some(
            "New people to discover\n\
             Suggested accounts based on your contacts\n\
             Line one\nLine two\nLine three\n\
             First\nSecond\n\
             Cell A\nCell B\nHead C\n\
             Quoted\n\
             Examples stay one word\n\
             Acme\nHello\nSale\nToday"
        )
    );
    Ok(())
}

#[test]
fn priority_headers() -> R {
    use mailcrane_mime::Priority;
    // #264: each header form, garbage as normal, and X-Priority first.
    for (file, want) in [
        ("priority-x-high.eml", Priority::High),
        ("priority-importance-low.eml", Priority::Low),
        ("priority-rfc2156-urgent.eml", Priority::High),
        ("priority-garbage.eml", Priority::Normal),
        ("priority-x-wins.eml", Priority::Low),
        ("plain-ascii.eml", Priority::Normal),
    ] {
        assert_eq!(load(file)?.priority, want, "{file}");
    }
    Ok(())
}

#[test]
fn priority_values() {
    use mailcrane_mime::{priority_of, Priority};
    let x = |v| priority_of(Some(v), None, None);
    assert_eq!(x("1"), Priority::High);
    assert_eq!(x("2 (High)"), Priority::High);
    assert_eq!(x(" 3 (Normal)"), Priority::Normal);
    assert_eq!(x("4 (Low)"), Priority::Low);
    assert_eq!(x("5 (Lowest)"), Priority::Low);
    for garbage in [
        "", "0", "6", "9", "high", "\u{0}1", "10", "1x", "5000", "3.5",
    ] {
        assert_eq!(x(garbage), Priority::Normal, "{garbage:?}");
    }
    let imp = |v| priority_of(None, Some(v), None);
    assert_eq!(imp("HIGH"), Priority::High);
    assert_eq!(imp("low"), Priority::Low);
    assert_eq!(imp("normal"), Priority::Normal);
    assert_eq!(
        imp("urgent"),
        Priority::Normal,
        "Importance has no 'urgent'"
    );
    let prio = |v| priority_of(None, None, Some(v));
    assert_eq!(prio("urgent"), Priority::High);
    assert_eq!(prio("Non-Urgent"), Priority::Low);
    assert_eq!(prio("normal"), Priority::Normal);
    // An unparseable X-Priority falls through to Importance.
    assert_eq!(
        priority_of(Some("banana"), Some("high"), None),
        Priority::High
    );
    assert_eq!(priority_of(None, None, None), Priority::Normal);
}

/// #1232: a `text/plain` part that holds an HTML document (bulk senders
/// label it so) previews as its text, like a `text/html` part. The body
/// text keeps what the sender wrote (its URLs, a draft as written).
#[test]
fn plain_part_holding_html_previews_as_text() -> R {
    let m = load("plain-is-html.eml")?;
    assert_eq!(
        m.snippet,
        "Your parcel was delivered at 08:41 to your door."
    );
    assert!(
        plain(&m).contains("<p>Your parcel was delivered</p>"),
        "{}",
        plain(&m)
    );
    assert_eq!(m.attachments.len(), 1);
    Ok(())
}

/// #1246: that part is the HTML to show (through the sanitiser), and its
/// visible text is what a reply quotes and search indexes. `text_plain`
/// itself is unchanged.
#[test]
fn plain_part_holding_html_is_shown_as_html_and_quoted_as_text() -> R {
    let m = load("plain-is-html.eml")?;
    assert!(m.text_html.is_none());
    let shown = m.html_or_plain_html().ok_or("html to show")?;
    assert_eq!(shown.as_unsanitised_str(), plain(&m));
    assert_eq!(
        m.readable_text().as_deref(),
        Some("Your parcel was delivered\nat 08:41 to your door.")
    );
    assert!(plain(&m).contains("<p>Your parcel was delivered</p>"));
    Ok(())
}

fn message(content_type: &str, body: &str) -> Result<ParsedMessage, mailcrane_mime::MimeError> {
    parse_message(
        format!(
            "From: a@example.org\r\nSubject: s\r\nMIME-Version: 1.0\r\n\
             Content-Type: {content_type}\r\n\r\n{body}\r\n"
        )
        .as_bytes(),
    )
}

/// #1246: a real HTML part wins over a plain part that looks like HTML,
/// and plain text that only starts with an address in brackets stays plain.
#[test]
fn html_or_plain_html_prefers_the_html_part_and_leaves_plain_text_alone() -> R {
    let both = message(
        "multipart/alternative; boundary=\"b\"",
        "--b\r\nContent-Type: text/plain\r\n\r\n<html><body>Plain</body></html>\r\n\
         --b\r\nContent-Type: text/html\r\n\r\n<p>Real</p>\r\n--b--",
    )?;
    let shown = both.html_or_plain_html().ok_or("html")?;
    assert!(shown.as_unsanitised_str().contains("<p>Real</p>"));
    assert_eq!(both.readable_text(), both.text_plain);

    let quote = "<bodyshop@example.org> wrote:\r\n> Hi";
    let plain_text = message("text/plain", quote)?;
    assert!(plain_text.html_or_plain_html().is_none());
    assert_eq!(plain_text.readable_text(), plain_text.text_plain);

    let html_only = message("text/html", "<p>Only</p>")?;
    assert_eq!(html_only.readable_text(), html_only.text_plain);
    Ok(())
}

/// #1407 review: the text to share is the one the reader shows: the HTML
/// part's, not an unfilled plain part's; an HTML part with only an image and
/// padding gives the plain part; a plain message gives its text.
#[test]
fn shown_text_is_the_html_parts_unless_it_has_none() -> R {
    let filled = load("placeholder-plain-part.eml")?;
    let text = filled.shown_text().ok_or("text")?;
    assert!(text.contains("Hi Bob, your order has shipped."), "{text:?}");
    assert!(!text.contains("MailBody"), "{text:?}");

    let image_only = load("placeholder-image-only-html.eml")?;
    assert_eq!(image_only.shown_text(), image_only.text_plain);

    let plain = message("text/plain", "Just words")?;
    // CR LF is a line feed in the shown text (#2539).
    assert_eq!(plain.shown_text().as_deref(), Some("Just words\n"));
    Ok(())
}

/// #2539: the shown text has no control character but a line feed or a tab,
/// spelled as an entity in HTML or raw in a plain part.
#[test]
fn shown_text_has_no_control_characters() -> R {
    let html = message("text/html", "<p>Ann&#x1B;[31m<br>Bob&#13;&#7;</p>")?;
    assert_eq!(html.shown_text().ok_or("text")?.trim_end(), "Ann[31m\nBob");
    let plain = message("text/plain", "Ann\u{1B}[31m\u{7}\tBob")?;
    assert_eq!(plain.shown_text().ok_or("text")?.trim_end(), "Ann[31m\tBob");
    Ok(())
}

/// #1232: an HTML body followed by a PDF attachment previews as text.
#[test]
fn html_body_with_an_attachment_previews_as_text() -> R {
    let m = load("html-mixed-pdf.eml")?;
    assert_eq!(m.snippet, "Your parcel is on its way It arrives tomorrow.");
    assert_eq!(m.attachments.len(), 1);
    Ok(())
}

/// #1277: the snippet is taken from the part the reader shows. With a
/// `text/html` alternative that is the HTML, so a `text/plain` part left
/// as an unfilled mail-merge placeholder never reaches the list; text in a
/// comment, `<template>` or `<style>`, which the reader never shows, stays
/// out too. The body text keeps the plain part as the sender wrote it.
#[test]
fn snippet_comes_from_the_html_the_reader_shows() -> R {
    let m = load("placeholder-plain-part.eml")?;
    assert_eq!(
        m.snippet,
        "Hi Bob, your order has shipped. It arrives on Friday."
    );
    assert_eq!(plain(&m).trim(), "{{MailBody}}");
    Ok(())
}

/// #1277: a placeholder that every part holds is what the sender sent, and
/// what the reader shows, so the snippet shows it too.
#[test]
fn a_placeholder_in_every_part_is_kept() -> R {
    let m = load("placeholder-every-part.eml")?;
    assert_eq!(m.snippet, "{{MailBody}}");
    Ok(())
}

/// #1277: an HTML part with no text (one image and preheader padding)
/// falls back to the plain part's text, rather than an empty preview.
#[test]
fn an_html_part_with_no_text_falls_back_to_the_plain_part() -> R {
    let m = load("placeholder-image-only-html.eml")?;
    assert_eq!(m.snippet, "Our winter sale starts today.");
    Ok(())
}

/// #1277: a plain alternative that differs from the HTML previews as the
/// HTML, which is what opening the message shows.
#[test]
fn multipart_alternative_previews_as_the_html() -> R {
    let m = load("multipart-alternative.eml")?;
    assert_eq!(m.snippet, "HTML version");
    Ok(())
}

// --- Calendar invites (#263) ---

#[test]
fn imip_invite_is_read_from_its_calendar_part() -> R {
    let m = load("invite-request.eml")?;
    let invite = m.invite.ok_or("no invite")?;
    assert_eq!(invite.method, mailcrane_mime::calendar::Method::Request);
    assert_eq!(invite.uid, "7kq3h1example0abc@example.com");
    assert_eq!(invite.summary.as_deref(), Some("Team sync"));
    // The calendar part isn't body text.
    assert!(!plain(&load("invite-request.eml")?).contains("BEGIN:VCALENDAR"));
    Ok(())
}

#[test]
fn attached_ics_file_is_read_without_a_method_parameter() -> R {
    // Sent as application/octet-stream named meeting.ics, base64.
    let m = load("invite-ics-attachment.eml")?;
    let invite = m.invite.ok_or("no invite")?;
    assert_eq!(invite.method, mailcrane_mime::calendar::Method::Request);
    assert_eq!(invite.sequence, 2);
    assert_eq!(
        invite.start,
        Some(mailcrane_mime::calendar::EventTime::Offset {
            local: "2026-07-15T14:00:00".into(),
            offset_minutes: 120,
            label: "W. Europe Standard Time".into()
        })
    );
    Ok(())
}

/// #1661: the top-level Delivered-To fields (RFC 9228) servers added, the
/// earliest hop first, the junk one skipped, none from the body, and not the
/// one the sender wrote below the last Received (#1675 review); Reply-To
/// (RFC 5322 §3.6.2) is read.
#[test]
fn every_delivered_to_of_an_alias_message_is_read() -> R {
    let path = format!(
        "{}/../../../tests/fixtures/mime/delivered-to-alias.eml",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read(path)?;
    assert_eq!(
        mailcrane_mime::delivered_to(&raw)?,
        ["ADMIN@example.org", "alice@example.org"]
    );
    let m = parse_message(&raw)?;
    assert_eq!(
        m.reply_to.first().map(|a| a.email.as_str()),
        Some("desk@example.com")
    );
    Ok(())
}

#[test]
fn cancellation_is_read() -> R {
    let m = load("invite-cancel.eml")?;
    let invite = m.invite.ok_or("no invite")?;
    assert_eq!(invite.method, mailcrane_mime::calendar::Method::Cancel);
    assert!(invite.cancelled);
    Ok(())
}

#[test]
fn imip_method_names_the_calendar_parts_method() -> R {
    let path = |n: &str| {
        format!(
            "{}/../../../tests/fixtures/mime/{n}",
            env!("CARGO_MANIFEST_DIR")
        )
    };
    let request = std::fs::read(path("invite-request.eml"))?;
    assert_eq!(
        mailcrane_mime::imip_method(&request)?.as_deref(),
        Some("REQUEST")
    );
    let attached = std::fs::read(path("invite-ics-attachment.eml"))?;
    assert_eq!(mailcrane_mime::imip_method(&attached)?, None);
    Ok(())
}

#[test]
fn mail_without_a_calendar_has_no_invite() -> R {
    assert!(load("multipart-mixed-pdf.eml")?.invite.is_none());
    assert!(load("nested-rfc822.eml")?.invite.is_none());
    Ok(())
}

#[test]
fn invite_inside_a_forwarded_message_is_not_this_messages_invite() -> R {
    let path = format!(
        "{}/../../../tests/fixtures/mime/invite-request.eml",
        env!("CARGO_MANIFEST_DIR")
    );
    let inner = std::fs::read_to_string(path)?;
    let outer = format!(
        "From: a@example.org\r\nTo: b@example.org\r\nSubject: Fwd\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"o\"\r\n\r\n--o\r\nContent-Type: text/plain\r\n\r\nsee below\r\n\
--o\r\nContent-Type: message/rfc822\r\n\r\n{inner}\r\n--o--\r\n"
    );
    assert!(parse_message(outer.as_bytes())?.invite.is_none());
    Ok(())
}

/// The names of the files the reader lists for fixture `name`, in order,
/// with `""` for a nameless one.
fn listed_names(name: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let raw = raw(name)?;
    let m = parse_message(&raw)?;
    let ids = mailcrane_mime::listed_part_ids(&raw, &m);
    Ok(m.attachments
        .into_iter()
        .filter(|a| ids.contains(&a.part_id))
        .map(|a| a.filename.unwrap_or_default())
        .collect())
}

/// #2043: an invite's own nameless `text/calendar` part is shown as the card,
/// so it isn't listed as an "Unnamed file" too; a named `.ics` stays listed.
#[test]
fn an_invites_nameless_calendar_part_is_not_listed() -> R {
    assert_eq!(listed_names("invite-request.eml")?, ["invite.ics"]);
    assert!(listed_names("invite-cancel.eml")?.is_empty());
    assert_eq!(listed_names("invite-ics-attachment.eml")?, ["meeting.ics"]);
    assert!(load("invite-ics-attachment.eml")?.invite.is_some());
    Ok(())
}

/// #2043: a forward still takes the invite's calendar part along, named
/// `invite.ics`; the parts it takes are the listed ones plus that one.
#[test]
fn a_forward_takes_the_invites_calendar_part_as_invite_ics() -> R {
    let cancel = raw("invite-cancel.eml")?;
    let files = mailcrane_mime::forwarded_attachments_of(&cancel)?;
    let files: Vec<(Option<&str>, &str)> = files
        .iter()
        .map(|f| (f.filename.as_deref(), f.mime_type.as_str()))
        .collect();
    assert_eq!(files, [(Some("invite.ics"), "text/calendar")]);
    let m = parse_message(&cancel)?;
    assert_eq!(
        mailcrane_mime::forwarded_part_ids(&cancel, &m),
        m.invite_part.into_iter().collect::<Vec<_>>()
    );
    let named = raw("invite-ics-attachment.eml")?;
    let names: Vec<Option<String>> = mailcrane_mime::forwarded_attachments_of(&named)?
        .into_iter()
        .map(|f| f.filename)
        .collect();
    assert_eq!(names, [Some("meeting.ics".to_owned())]);
    Ok(())
}

/// #2043 tricky inputs: a nameless calendar part with no card (it doesn't
/// parse), and a nameless file of another type, both stay listed.
#[test]
fn a_nameless_part_with_no_card_stays_listed() -> R {
    let message = |content_type: &str, body: &str| {
        format!(
            "From: a@example.org\r\nTo: b@example.org\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/alternative; boundary=\"b\"\r\n\r\n--b\r\n\
Content-Type: text/plain\r\n\r\nhi\r\n--b\r\nContent-Type: {content_type}\r\n\r\n\
{body}\r\n--b--\r\n"
        )
    };
    for (content_type, body) in [
        ("text/calendar; method=REQUEST", "not a calendar"),
        ("application/ics", "BEGIN:VCALENDAR"),
        ("application/octet-stream", "data"),
    ] {
        let raw = message(content_type, body);
        let m = parse_message(raw.as_bytes())?;
        let ids = mailcrane_mime::listed_part_ids(raw.as_bytes(), &m);
        assert_eq!(ids.len(), 1, "{content_type}: {:?}", m.attachments);
    }
    Ok(())
}

fn raw(name: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    Ok(std::fs::read(&path)?)
}

/// #1609, #1611: an iPhone photo between two text parts of a
/// `multipart/mixed` is listed and can be saved, and the two texts are on
/// their own lines. The body is plain text, so there's no HTML.
#[test]
fn inline_image_in_mixed_is_listed_and_texts_are_separated() -> R {
    let bytes = raw("mixed-inline-image-ios.eml")?;
    let m = parse_message(&bytes)?;
    assert_eq!(plain(&m), "Here you go\nSent from my iPhone");
    assert!(m.text_html.is_none());
    assert_eq!(m.snippet, "Here you go Sent from my iPhone");
    assert_eq!(m.attachments.len(), 1);
    let a = &m.attachments[0];
    assert_eq!(a.filename.as_deref(), Some("IMG_1234.jpg"));
    assert_eq!(a.mime_type, "image/jpeg");
    assert_eq!(a.size, 16);
    assert_eq!(a.content_id.as_deref(), Some("img1@example.org"));
    assert_eq!(a.disposition, Disposition::Inline);
    let saved = mailcrane_mime::attachment_part(&bytes, &a.part_id)?.ok_or("no part")?;
    assert_eq!(saved.filename.as_deref(), Some("IMG_1234.jpg"));
    assert_eq!(saved.bytes, b"0123456789abcdef");
    let inline = mailcrane_mime::inline_part(&bytes, "img1@example.org")?.ok_or("no inline")?;
    assert_eq!(inline.bytes, b"0123456789abcdef");
    // Forwarding still takes only attached files (unchanged).
    assert!(mailcrane_mime::attachments_of(&bytes)?.is_empty());
    Ok(())
}

/// #1610: a list footer sent as its own `text/plain` part beside an HTML
/// body is shown after it, escaped, and is in the text too.
#[test]
fn list_footer_beside_html_is_shown_escaped() -> R {
    let m = load("mixed-list-footer.eml")?;
    let h = html(&m);
    let body = h.find("<p>Hello list</p>").ok_or("html part")?;
    let footer = h
        .find("To unsubscribe, write to lists@example.org &lt;b&gt;not bold&lt;/b&gt;")
        .ok_or("footer")?;
    assert!(body < footer);
    assert!(h
        .get(body..footer)
        .is_some_and(|between| between.contains("<br>")));
    assert!(!h.contains("<b>"));
    assert_eq!(
        plain(&m),
        "Hello list\nTo unsubscribe, write to lists@example.org <b>not bold</b>"
    );
    assert!(m.attachments.is_empty());
    Ok(())
}

/// #1611: two plain parts don't run together.
#[test]
fn two_plain_parts_are_separated() -> R {
    let m = load("mixed-two-plain.eml")?;
    assert_eq!(plain(&m), "See you at 5\nThanks, Ana");
    assert!(m.text_html.is_none());
    assert_eq!(m.snippet, "See you at 5 Thanks, Ana");
    assert!(m.attachments.is_empty());
    Ok(())
}

/// #1611: two HTML parts with no block tags are separated too.
#[test]
fn two_html_parts_are_separated() -> R {
    let m = message(
        "multipart/mixed; boundary=\"b\"",
        "--b\r\nContent-Type: text/html\r\n\r\nOne\r\n\
         --b\r\nContent-Type: text/html\r\n\r\nTwo\r\n--b--",
    )?;
    assert!(html(&m).contains("One<br>Two"));
    let lines: Vec<&str> = plain(&m).lines().collect();
    assert_eq!(lines, ["One", "Two"]);
    Ok(())
}

/// #1610: a plain part beside an HTML part in `multipart/mixed` reaches
/// both the HTML (escaped) and the text.
#[test]
fn plain_and_html_side_by_side_in_mixed() -> R {
    let m = message(
        "multipart/mixed; boundary=\"b\"",
        "--b\r\nContent-Type: text/plain\r\n\r\nPlain <i>note</i>\r\n\
         --b\r\nContent-Type: text/html\r\n\r\n<p>Html note</p>\r\n--b--",
    )?;
    assert_eq!(plain(&m), "Plain <i>note</i>\nHtml note");
    let h = html(&m);
    let first = h
        .find("Plain &lt;i&gt;note&lt;/i&gt;")
        .ok_or("plain part")?;
    let second = h.find("<p>Html note</p>").ok_or("html part")?;
    assert!(first < second);
    assert!(!h.contains("<i>"));
    Ok(())
}

/// #1609: a `cid:` image in `multipart/mixed` with no `related` wrapper
/// and no Content-Disposition is found for the HTML and can be saved.
#[test]
fn cid_image_in_mixed_without_related() -> R {
    let bytes = raw("mixed-cid-no-related.eml")?;
    let m = parse_message(&bytes)?;
    assert!(html(&m).contains("cid:logo@example.org"));
    assert_eq!(m.attachments.len(), 1);
    let a = &m.attachments[0];
    assert_eq!(a.mime_type, "image/png");
    assert_eq!(a.content_id.as_deref(), Some("logo@example.org"));
    assert_eq!(a.disposition, Disposition::Inline);
    assert_eq!(a.size, 8);
    let part = mailcrane_mime::inline_part(&bytes, "logo@example.org")?.ok_or("no part")?;
    assert_eq!(part.bytes, b"PNGBYTES");
    let images = mailcrane_mime::inline_parts_where(&bytes, |t| t.starts_with("image/"))?;
    assert_eq!(images.len(), 1);
    let saved = mailcrane_mime::attachment_part(&bytes, &a.part_id)?.ok_or("no save")?;
    assert_eq!(saved.bytes, b"PNGBYTES");
    Ok(())
}

/// An empty part is still a body, as before #1610 and #1611: an empty
/// HTML part gives empty HTML (the sanitiser's idempotence check relies
/// on it), an empty plain part gives empty text.
#[test]
fn an_empty_part_is_an_empty_body() -> R {
    let m = parse_message(b"Content-Type: text/html\r\n\r\n")?;
    assert_eq!(
        m.text_html.as_ref().map(|h| h.as_unsanitised_str()),
        Some("")
    );
    let m = parse_message(b"Content-Type: text/plain\r\n\r\n")?;
    assert_eq!(m.text_plain.as_deref(), Some(""));
    assert!(m.text_html.is_none());
    Ok(())
}

/// #1609 review: an image in a `mixed` under `alternative` is in a body
/// list and in `attachments`; it is inline either way.
#[test]
fn image_in_mixed_under_alternative_is_inline() -> R {
    let bytes = b"MIME-Version: 1.0\r\n\
        Content-Type: multipart/alternative; boundary=\"a\"\r\n\r\n\
        --a\r\nContent-Type: text/plain\r\n\r\nLogo\r\n\
        --a\r\nContent-Type: multipart/mixed; boundary=\"m\"\r\n\r\n\
        --m\r\nContent-Type: text/html\r\n\r\n<p><img src=\"cid:a@example.org\"></p>\r\n\
        --m\r\nContent-Type: image/png\r\nContent-ID: <a@example.org>\r\n\r\nPNG\r\n\
        --m\r\nContent-Type: text/html\r\n\r\n<p>End</p>\r\n\
        --m--\r\n--a--\r\n";
    let m = parse_message(bytes)?;
    assert_eq!(m.attachments.len(), 1);
    assert_eq!(m.attachments[0].disposition, Disposition::Inline);
    assert!(mailcrane_mime::attachments_of(bytes)?.is_empty());
    Ok(())
}

/// A plain-only message stays plain: the `text/plain` part mail-parser
/// also puts in the HTML list (it stands in for the missing HTML) never
/// becomes HTML.
#[test]
fn plain_parts_alone_never_become_html() -> R {
    for name in [
        "plain-ascii.eml",
        "multipart-mixed-pdf.eml",
        "plain-is-html.eml",
    ] {
        let m = load(name)?;
        assert!(m.text_html.is_none(), "{name}");
    }
    let only_plain = message(
        "multipart/alternative; boundary=\"b\"",
        "--b\r\nContent-Type: text/plain\r\n\r\nJust text\r\n--b--",
    )?;
    assert!(only_plain.text_html.is_none());
    assert_eq!(plain(&only_plain), "Just text");
    Ok(())
}

/// #1884: thousands of empty `filename=""` parameters parse without a panic,
/// and the part keeps no name, the decision IMAP's BODYSTRUCTURE scan makes
/// for the same part (its 64-parameter cap leaves the name out).
#[test]
fn attachment_filename_flood() -> R {
    // The flood is in the header: every continuation line is a fold.
    let raw = std::fs::read_to_string(format!(
        "{}/../../../tests/fixtures/mime/attachment-filename-flood.eml",
        env!("CARGO_MANIFEST_DIR")
    ))?;
    let (head, _) = raw.split_once("\r\n\r\nAAAA").ok_or("no part body")?;
    let disposition = head
        .split("Content-Disposition:")
        .nth(1)
        .ok_or("no header")?;
    assert_eq!(disposition.matches("filename=\"\"").count(), 5_000);
    assert!(disposition.lines().skip(1).all(|l| l.starts_with(' ')));
    let m = load("attachment-filename-flood.eml")?;
    assert_eq!(plain(&m).trim(), "The body.");
    assert_eq!(m.attachments.len(), 1);
    assert_eq!(m.attachments[0].filename, None);
    Ok(())
}

#[test]
fn read_receipt_requests() -> R {
    // #264, RFC 8098 §2.1: one field, one address, kept as written.
    let m = load("mdn-request.eml")?;
    let dnt: Vec<&str> = m
        .disposition_notification_to
        .iter()
        .map(|a| a.email.as_str())
        .collect();
    assert_eq!(dnt, ["Ann@example.org"]);
    assert_eq!(m.return_path.as_deref(), Some("Ann@Example.ORG"));
    // Two addresses in one field: both kept, so the app can see it is not one.
    let two = load("mdn-request-two-addresses.eml")?;
    assert_eq!(two.disposition_notification_to.len(), 2);
    assert_eq!(two.return_path.as_deref(), Some("ann@example.org"));
    // Two fields: no request at all; `<>` is no Return-Path (RFC 5321 §4.5.5).
    let fields = load("mdn-request-two-fields.eml")?;
    assert!(fields.disposition_notification_to.is_empty());
    assert_eq!(fields.return_path, None);
    // None asked.
    let plain = load("plain-ascii.eml")?;
    assert!(plain.disposition_notification_to.is_empty());
    assert_eq!(plain.return_path, None);
    Ok(())
}

/// #3168: the plain-text messages QA delivers to check how links with bidi
/// controls and invisible characters are underlined (#2846, #3159). Each
/// link line must reach the reader with its characters where they were
/// sent; the expected code points are written here, not read from the files.
#[test]
fn link_control_qa_messages_keep_their_characters() -> R {
    let link_lines: [(&str, Vec<String>); 7] = [
        (
            "link-bidi-override-before.eml",
            vec!["\u{202E}https://example.org/moc.lapyap.www".into()],
        ),
        (
            "link-bidi-inside.eml",
            vec!["https://example.org/\u{202E}moc.lapyap.www//:sptth".into()],
        ),
        (
            "link-lri-wrapped.eml",
            vec!["\u{2066}https://example.org/isolated\u{2069}".into()],
        ),
        (
            "link-override-closed.eml",
            vec![
                "\u{202E}abc\u{202C} https://example.org/closed".into(),
                "\u{202E}abc https://example.org/open".into(),
            ],
        ),
        (
            "link-zwnj-persian.eml",
            // ARABIC LETTER MEEM, FARSI YEH, ZWNJ, KHAH, WAW, ALEF, HEH, MEEM.
            vec![
                "https://example.org/wiki/\u{645}\u{6CC}\u{200C}\u{62E}\u{648}\u{627}\u{647}\u{645}"
                    .into(),
            ],
        ),
        (
            "link-zwj-emoji.eml",
            // WOMAN, ZWJ, PERSONAL COMPUTER.
            vec!["https://example.org/\u{1F469}\u{200D}\u{1F4BB}".into()],
        ),
        (
            "link-invisible-chars.eml",
            [
                ("word-joiner", '\u{2060}'),
                ("soft-hyphen", '\u{AD}'),
                ("grapheme-joiner", '\u{34F}'),
                ("hangul-filler", '\u{3164}'),
                ("tag", '\u{E0041}'),
            ]
            .iter()
            .map(|(path, c)| format!("https://example.org/{path}/a{c}b"))
            .collect(),
        ),
    ];
    for (i, (name, want)) in link_lines.iter().enumerate() {
        let m = load(name)?;
        let subject = m.subject.clone().unwrap_or_default();
        assert!(
            subject.starts_with(&format!("3168 link {}: ", i + 1)),
            "{name}: {subject}"
        );
        assert_eq!(m.from[0].email, "ann@example.org", "{name}");
        assert_eq!(m.to[0].email, "bob@example.com", "{name}");
        assert!(m.text_html.is_none(), "{name}");
        let text = plain(&m);
        // The link lines are the last ones, after the QA note and an empty line.
        let lines: Vec<&str> = text.lines().collect();
        let want: Vec<&str> = want.iter().map(String::as_str).collect();
        let tail = lines.get(lines.len().saturating_sub(want.len())..);
        assert_eq!(tail, Some(&want[..]), "{name}");
        assert!(text.contains("QA: "), "{name}: says what QA should see");
        // Only example.org and example.com, in the headers and the body.
        let raw = std::fs::read_to_string(format!(
            "{}/../../../tests/fixtures/mime/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))?;
        let headers = raw.split("\n\n").next().unwrap_or_default();
        for host in hosts(headers).chain(hosts(text)) {
            assert!(
                host == "example.org" || host == "example.com",
                "{name}: host {host}"
            );
        }
    }
    // Dated a minute apart, so they sort together and in order.
    let dates: Vec<i64> = link_lines
        .iter()
        .map(|(name, _)| load(name).map(|m| m.date.unwrap_or_default()))
        .collect::<Result<_, _>>()?;
    assert!(dates.windows(2).all(|w| w[1] - w[0] == 60), "{dates:?}");
    Ok(())
}

/// The host after each `://` and the domain after each `@` in [text], up to
/// the first character a host can't hold.
fn hosts(text: &str) -> impl Iterator<Item = &str> {
    let starts = text
        .match_indices("://")
        .map(|(i, _)| i + 3)
        .chain(text.match_indices('@').map(|(i, _)| i + 1));
    starts.map(move |start| {
        let rest = text.get(start..).unwrap_or_default();
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
            .unwrap_or(rest.len());
        rest.get(..end).unwrap_or_default()
    })
}
