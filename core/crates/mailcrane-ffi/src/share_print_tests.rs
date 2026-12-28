//! Tests for the reader's Share and Print (#1407), over the message fixtures.

use super::*;
use crate::messages::tests::{
    fixture, header, html_message, setup, with_body, with_header_and_body,
};
use crate::messages::{get_message, MAX_SHOWN_RECIPIENTS};
use mailcrane_store::FolderId;

fn share(path: &str, id: i64) -> ShareText {
    share_text(path.to_owned(), id)
        .expect("share")
        .expect("downloaded")
}

/// The app's English words, and a date as the app formats it.
fn labels() -> PrintLabels {
    PrintLabels {
        subject: "Subject".into(),
        from: "From".into(),
        to: "To".into(),
        cc: "Cc".into(),
        date: "Date".into(),
        date_text: "25 Nov 2026, 08:00".into(),
    }
}

fn print(path: &str, id: i64, allow_remote: bool) -> String {
    print_document(path.to_owned(), id, allow_remote, labels())
        .expect("print")
        .expect("downloaded")
}

/// The document's Content-Security-Policy `content` value.
fn csp(doc: &str) -> &str {
    let start = doc
        .find("Content-Security-Policy\" content=\"")
        .expect("a CSP")
        + "Content-Security-Policy\" content=\"".len();
    let rest = doc.get(start..).unwrap_or_default();
    rest.get(..rest.find('"').expect("closed"))
        .unwrap_or_default()
}

fn reader_html(path: &str, id: i64, allow_remote: bool) -> String {
    match get_message(path.to_owned(), id, allow_remote)
        .expect("message")
        .body
    {
        MessageBody::Html { html, .. } => html,
        other => panic!("expected HTML, got {other:?}"),
    }
}

#[test]
fn share_text_is_the_subject_and_the_plain_text() {
    let (_dir, path, folder) = setup();
    let id = with_body(&path, folder, 1, &fixture("mime", "plain-ascii.eml"));
    let shared = share(&path, id);
    assert_eq!(shared.subject, "Message 1");
    assert!(shared.text.starts_with("Hello Bob,"), "{:?}", shared.text);
    assert!(!shared.text.contains('\r'));
}

/// An HTML-only message shares its visible text, with no tags.
#[test]
fn share_text_of_html_is_its_visible_text() {
    let (_dir, path, folder) = setup();
    let raw = html_message("<p>Hi <b>there</b> &amp; you</p><script>alert(1)</script>");
    let id = with_body(&path, folder, 1, &raw);
    let text = share(&path, id).text;
    assert!(text.contains("Hi there & you"), "{text:?}");
    assert!(!text.contains('<') && !text.contains("alert"), "{text:?}");
}

/// A message with both parts shares the HTML part's text, the one the reader
/// shows, not a `text/plain` alternative that says something else (#1407
/// review, as the snippet since #1277).
#[test]
fn share_text_of_both_parts_is_the_html_parts_text() {
    let (_dir, path, folder) = setup();
    let id = with_body(
        &path,
        folder,
        1,
        &fixture("mime", "placeholder-plain-part.eml"),
    );
    let text = share(&path, id).text;
    assert!(text.contains("Hi Bob, your order has shipped."), "{text:?}");
    assert!(!text.contains("MailBody"), "{text:?}");
}

/// An HTML part with no text (one image and padding) shares the plain part instead.
#[test]
fn share_text_of_an_html_part_without_text_is_the_plain_part() {
    let (_dir, path, folder) = setup();
    let id = with_body(
        &path,
        folder,
        1,
        &fixture("mime", "placeholder-image-only-html.eml"),
    );
    assert_eq!(
        share(&path, id).text.trim(),
        "Our winter sale starts today."
    );
}

/// A right-to-left message prints from the right: its text and header values
/// take their direction from their own words.
#[test]
fn print_lets_right_to_left_text_set_its_direction() {
    let (_dir, path, folder) = setup();
    let raw = "From: ana@example.org\r\nSubject: \u{05e9}\u{05dc}\u{05d5}\u{05dd}\r\n\
Content-Type: text/plain; charset=utf-8\r\n\r\n\u{05e9}\u{05dc}\u{05d5}\u{05dd}\r\n";
    let id = with_body(&path, folder, 1, raw.as_bytes());
    let doc = print(&path, id, false);
    assert!(doc.contains("<pre dir=\"auto\">"), "{doc}");
    assert!(doc.contains("<td dir=\"auto\""), "{doc}");
    assert!(doc.contains("text-align:start") && !doc.contains("text-align:left"));
}

/// A plain part holding an HTML document shares its text too (`readable_text`, #1246).
#[test]
fn share_text_of_a_plain_part_holding_html_has_no_tags() {
    let (_dir, path, folder) = setup();
    let id = with_body(&path, folder, 1, &fixture("mime", "plain-is-html.eml"));
    let text = share(&path, id).text;
    assert!(!text.contains("<html") && !text.contains("<p"), "{text:?}");
}

#[test]
fn share_text_drops_controls_and_bidi_but_keeps_lines_and_tabs() {
    let (_dir, path, folder) = setup();
    let mut row = header(folder, 1, 1_000);
    row.subject = "invoice\u{202E}fdp.exe".into();
    let raw =
        "From: ana@example.org\r\nSubject: x\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\
               one\u{7}\ttab\r\ntwo\u{202E}three\r\n";
    let id = with_header_and_body(&path, &row, raw.as_bytes());
    let shared = share(&path, id);
    assert_eq!(shared.subject, "invoicefdp.exe");
    assert!(
        shared.text.starts_with("one\ttab\ntwothree"),
        "{:?}",
        shared.text
    );
}

#[test]
fn share_text_is_cut_to_the_intent_limit() {
    let (_dir, path, folder) = setup();
    let body = "a".repeat(MAX_SHARE_UTF16 * 2);
    let raw = format!("From: ana@example.org\r\nContent-Type: text/plain\r\n\r\n{body}\r\n");
    let id = with_body(&path, folder, 1, raw.as_bytes());
    assert_eq!(share(&path, id).text.chars().count(), MAX_SHARE_UTF16);
}

/// #1407 review: the cap counts as Java does, so text outside the BMP (2
/// units a character) is cut at half as many characters, and never mid-pair.
#[test]
fn share_text_counts_utf16_units() {
    let (_dir, path, folder) = setup();
    // One unit, then emoji: the cap falls in the middle of one, which is left out.
    let body = format!("a{}", "\u{1F4E7}".repeat(MAX_SHARE_UTF16));
    let raw = format!(
        "From: ana@example.org\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
    );
    let id = with_body(&path, folder, 1, raw.as_bytes());
    let text = share(&path, id).text;
    assert_eq!(text.encode_utf16().count(), MAX_SHARE_UTF16 - 1);
    assert_eq!(text.chars().count(), 1 + (MAX_SHARE_UTF16 - 1) / 2);
}

/// #1833: a hostile sender's huge subject is cut to the subject limit, in UTF-16 units and never mid-pair.
#[test]
fn share_subject_is_cut_to_its_limit() {
    let (_dir, path, folder) = setup();
    let mut row = header(folder, 1, 1_000);
    // One unit, then emoji: the cut falls in the middle of one, which is left out.
    row.subject = format!("a{}", "\u{1F4E7}".repeat(100_000));
    let id = with_header_and_body(
        &path,
        &row,
        b"From: ana@example.org\r\nContent-Type: text/plain\r\n\r\nhi\r\n",
    );
    let subject = share(&path, id).subject;
    assert_eq!(subject.encode_utf16().count(), MAX_SHARE_SUBJECT_UTF16 - 1);
    assert_eq!(
        subject.chars().count(),
        1 + (MAX_SHARE_SUBJECT_UTF16 - 1) / 2
    );
    // A short subject is untouched.
    row.subject = "Hello".into();
    let id = with_header_and_body(
        &path,
        &row,
        b"From: ana@example.org\r\nContent-Type: text/plain\r\n\r\nhi\r\n",
    );
    assert_eq!(share(&path, id).subject, "Hello");
}

/// Nothing to share or print until the body is downloaded, or once the message is gone.
#[test]
fn nothing_for_a_body_not_downloaded_or_a_gone_message() {
    let (_dir, path, folder) = setup();
    let store = Store::open(&path).expect("store");
    let id = store
        .upsert_message_header(&header(folder, 1, 1_000))
        .expect("insert")
        .0;
    drop(store);
    assert_eq!(share_text(path.clone(), id).expect("share"), None);
    assert_eq!(
        print_document(path.clone(), id, false, labels()).expect("print"),
        None
    );
    assert_eq!(share_text(path.clone(), 9_999).expect("share"), None);
    assert_eq!(
        print_document(path, 9_999, false, labels()).expect("print"),
        None
    );
}

/// The header block is escaped: a subject or name with markup prints as text.
#[test]
fn print_header_is_escaped() {
    let (_dir, path, folder) = setup();
    let mut row = header(folder, 1, 1_795_593_600);
    row.subject = "<b>Hi</b> & bye \"q\"".into();
    row.from_name = Some("<img src=x onerror=alert(1)>".into());
    let id = with_header_and_body(&path, &row, &html_message("<p>Body</p>"));
    let doc = print(&path, id, false);
    assert!(doc.contains("&lt;b&gt;Hi&lt;/b&gt; &amp; bye &quot;q&quot;"));
    assert!(doc.contains("&lt;img src=x onerror=alert(1)&gt; &lt;ana@example.org&gt;"));
    assert!(!doc.contains("<b>Hi</b>") && !doc.contains("<img src=x"));
    // To and Cc from the message, the date as the app gave it.
    assert!(doc.contains("Bob &lt;bob@example.com&gt;"));
    assert!(doc.contains("Cy &lt;cy@example.net&gt;"));
    assert!(doc.contains("25 Nov 2026, 08:00"));
    // The header comes first in the body, the message after it.
    let header_at = doc.find("Subject").expect("header");
    assert!(doc.find("<body>").expect("body") < header_at);
    assert!(header_at < doc.find("<p>Body</p>").expect("message"));
}

/// #1407 review: the labels are the app's, in its language, and escaped too;
/// an empty date leaves the Date row out.
#[test]
fn print_header_uses_the_apps_labels() {
    let (_dir, path, folder) = setup();
    let row = header(folder, 1, 1_795_593_600);
    let id = with_header_and_body(&path, &row, &html_message("<p>Body</p>"));
    let german = PrintLabels {
        subject: "Betreff".into(),
        from: "Von".into(),
        to: "An".into(),
        cc: "Kopie <&>".into(),
        date: "Datum".into(),
        date_text: String::new(),
    };
    let doc = print_document(path, id, false, german)
        .expect("print")
        .expect("downloaded");
    for label in ["Betreff", "Von", "An", "Kopie &lt;&amp;&gt;"] {
        assert!(doc.contains(&format!("{label}</th>")), "{label}");
    }
    assert!(!doc.contains("Datum") && !doc.contains("Subject"));
}

/// With remote images off, the print loads nothing remote: the reader's CSP and no remote `src`.
#[test]
fn print_without_remote_images_has_no_remote_source() {
    let (_dir, path, folder) = setup();
    let raw = html_message(
        "<p>Hi</p><img src=\"https://example.com/a.png\" width=\"100\" height=\"50\">",
    );
    let id = with_body(&path, folder, 1, &raw);
    let doc = print(&path, id, false);
    assert_eq!(csp(&doc), csp(&reader_html(&path, id, false)));
    assert!(!csp(&doc).contains("https:"));
    assert!(!doc.contains("https:"), "{doc}");

    let doc = print(&path, id, true);
    assert_eq!(csp(&doc), csp(&reader_html(&path, id, true)));
    assert!(csp(&doc).contains("https:"));
    assert!(doc.contains("src=\"https://example.com/a.png\""));
}

/// Trackers stay removed when remote images are allowed, as in the reader.
#[test]
fn print_with_remote_images_still_removes_trackers() {
    let (_dir, path, folder) = setup();
    let raw = html_message(
        "<p>Hi</p><img src=\"https://example.com/a.png\" width=\"100\" height=\"50\">\
         <img src=\"https://example.net/open.gif\" width=\"1\" height=\"1\">",
    );
    let id = with_body(&path, folder, 1, &raw);
    let doc = print(&path, id, true);
    assert!(doc.contains("example.com/a.png"));
    assert!(!doc.contains("open.gif"), "{doc}");
}

/// `cid:` images are rewritten as in the reader, for the print's web view to serve.
#[test]
fn print_keeps_inline_images() {
    let (_dir, path, folder) = setup();
    let id = with_body(
        &path,
        folder,
        1,
        &fixture("mime", "multipart-related-cid.eml"),
    );
    let doc = print(&path, id, false);
    assert!(
        doc.contains("src=\"mailcrane-cid://part/logo%40example.org\""),
        "{doc}"
    );
}

/// A reply's folded quote is printed after the new text.
#[test]
fn print_unfolds_the_quote() {
    let (_dir, path, folder) = setup();
    let id = with_body(&path, folder, 1, &fixture("mime", "quote-html-gmail.eml"));
    let Ok(MessageDetail {
        body: MessageBody::Html {
            quoted_html: Some(quoted),
            ..
        },
        ..
    }) = get_message(path.clone(), id, false)
    else {
        panic!("expected a folded quote");
    };
    let quoted_body = quoted
        .split("<body>")
        .nth(1)
        .and_then(|b| b.split("</body>").next())
        .expect("quote body");
    let doc = print(&path, id, false);
    assert!(doc.contains(quoted_body));
    assert_eq!(doc.matches("<body>").count(), 1);
    assert!(doc.ends_with("</body></html>"));
}

/// #1861: a message-wide `dir` prints as the reader shows it, on the one `<body>`, with the
/// header first in it and the folded quote after the new text.
#[test]
fn print_keeps_the_messages_direction() {
    let (_dir, path, folder) = setup();
    let id = with_body(&path, folder, 1, &fixture("html", "body-dir-rtl.eml"));
    let doc = print(&path, id, false);
    assert_eq!(doc.matches("<body").count(), 1, "{doc}");
    let body_at = doc
        .find("<body dir=\"rtl\">")
        .expect("the sender's direction");
    let header_at = doc.find("Subject</th>").expect("header");
    assert!(body_at < header_at, "{doc}");

    let raw = html_message(
        "<html><body dir=\"rtl\"><p>\u{0634}\u{0643}\u{0631}\u{0627}</p>\
         <blockquote>\u{0645}\u{0631}\u{062D}\u{0628}\u{0627}</blockquote></body></html>",
    );
    let id = with_body(&path, folder, 2, &raw);
    let doc = print(&path, id, false);
    assert_eq!(doc.matches("<body").count(), 1, "{doc}");
    let header_at = doc.find("Subject</th>").expect("header");
    let new_at = doc
        .find("\u{0634}\u{0643}\u{0631}\u{0627}")
        .expect("new text");
    let quote_at = doc
        .find("<blockquote>\u{0645}\u{0631}\u{062D}\u{0628}\u{0627}")
        .expect("the quote");
    assert!(doc.find("<body dir=\"rtl\">").expect("dir") < header_at);
    assert!(header_at < new_at && new_at < quote_at, "{doc}");
    assert!(doc.ends_with("</body></html>"));

    // #3169 review: content before the sender's `<html>` leaves the message with no
    // direction (`message_dir` reads no `<body>` after content), in print as in the reader,
    // the unfolded quote included.
    let raw = html_message(
        "<p>[EXTERNAL]</p><html><head></head><body dir=\"rtl\">\
         <p>\u{0634}\u{0643}\u{0631}\u{0627}</p>\
         <blockquote>\u{0645}\u{0631}\u{062D}\u{0628}\u{0627}</blockquote></body></html>",
    );
    let id = with_body(&path, folder, 3, &raw);
    let doc = print(&path, id, false);
    assert_eq!(doc.matches("<body").count(), 1, "{doc}");
    assert!(doc.contains("</head><body>"), "{doc}");
    assert!(!doc.contains("dir=\"rtl\""), "{doc}");
    assert!(
        doc.contains("<blockquote>\u{0645}\u{0631}\u{062D}\u{0628}\u{0627}"),
        "{doc}"
    );
}

#[test]
fn print_of_plain_text_is_escaped_in_a_pre() {
    let (_dir, path, folder) = setup();
    let raw =
        b"From: ana@example.org\r\nContent-Type: text/plain\r\n\r\n<script>x</script> & 1 < 2\r\n";
    let id = with_body(&path, folder, 1, raw);
    let doc = print(&path, id, false);
    assert!(
        doc.contains("<pre dir=\"auto\">&lt;script&gt;x&lt;/script&gt; &amp; 1 &lt; 2"),
        "{doc}"
    );
    assert!(!doc.contains("<script>"));
    assert!(!csp(&doc).contains("https:"));
}

/// A message with no text prints its header block alone.
#[test]
fn print_of_an_empty_body_is_the_header() {
    let (_dir, path, folder) = setup();
    let raw = b"From: ana@example.org\r\nContent-Type: text/plain\r\n\r\n";
    let id = with_body(&path, folder, 1, raw);
    let doc = print(&path, id, false);
    assert!(doc.contains("Message 1"));
    assert!(!doc.contains("<pre"));
    assert_eq!(share(&path, id).text, "");
}

/// #2722, #2718: the printout names each address as the reader shows it,
/// hidden characters marked: only the real domain for one that claims
/// another organisation through a second `@`, and no address (nor entry,
/// with no name) for one with no organisation. A printout has no banner, so
/// it never prints the stored claim.
#[test]
fn print_names_the_addresses_the_reader_shows() {
    let (_dir, path, folder) = setup();
    let mut row = header(folder, 1, 1_795_593_600);
    row.from_name = Some("Your Bank".into());
    row.from_addr = Some("security@yourbank.example@attacker.example".into());
    let raw = "From: Your Bank <\"security@yourbank.example\"@attacker.example>\r\n\
               To: <yourbank.example>, Bob <bob@example.com>\r\n\
               Cc: Cy <\"cy@yourbank.example\"@attacker\u{AD}.example>\r\n\
               Subject: Hi\r\nMIME-Version: 1.0\r\n\
               Content-Type: text/html; charset=utf-8\r\n\r\n<p>Body</p>\r\n";
    let id = with_header_and_body(&path, &row, raw.as_bytes());
    let m = get_message(path.clone(), id, false).expect("message");
    assert_eq!(m.from.email, "attacker.example");
    let table = header_table(&print(&path, id, false)).to_owned();
    assert!(!table.contains("yourbank.example"), "{table}");
    assert!(
        table.contains(&td("Your Bank &lt;attacker.example&gt;")),
        "{table}"
    );
    assert!(
        table.contains(&td("Bob &lt;bob@example.com&gt;")),
        "{table}"
    );
    assert!(
        table.contains(&td("Cy &lt;attacker\u{FFFD}.example&gt;")),
        "{table}"
    );
}

/// A header row's value cell holding exactly `value`.
fn td(value: &str) -> String {
    format!("<td dir=\"auto\" style=\"padding-block:0 2px\">{value}</td>")
}

/// The printed header row labelled `label`, or `None` without one.
fn row_value(table: &str, label: &str) -> Option<String> {
    let start = table.find(&format!("{label}</th>"))? + label.len() + "</th>".len();
    let rest = table.get(start..)?;
    let open = rest.find('>')? + 1;
    let close = rest.find("</td>")?;
    rest.get(open..close).map(str::to_owned)
}

/// #2722: a From address that claims an organisation by itself prints as
/// the reader shows it: no address for one with no organisation (the name
/// alone, as the rows keep it), the real domain for a claim through a
/// second `@`; never the claimed domain. An ordinary address prints as
/// before.
#[test]
fn print_from_row_matches_the_reader_for_a_self_claim() {
    let cases = [
        ("Your Bank", "yourbank.example", Some("Your Bank")),
        ("", "yourbank.example", None),
        (
            "Your Bank",
            "security@yourbank.example@attacker.example",
            Some("Your Bank &lt;attacker.example&gt;"),
        ),
        (
            "Your Bank",
            "security@yourbank.example@attacker\u{AD}.example",
            Some("Your Bank &lt;attacker\u{FFFD}.example&gt;"),
        ),
        (
            "Ana",
            "ana@example.com",
            Some("Ana &lt;ana@example.com&gt;"),
        ),
        ("", "ana@example.com", Some("ana@example.com")),
    ];
    for (name, addr, want) in cases {
        let (_dir, path, folder) = setup();
        let mut row = header(folder, 1, 1_795_593_600);
        row.from_name = Some(name.into());
        row.from_addr = Some(addr.into());
        let raw = format!(
            "From: {name} <{addr}>\r\nTo: Bob <bob@example.com>\r\nSubject: Hi\r\n\
             MIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Body</p>\r\n"
        );
        let id = with_header_and_body(&path, &row, raw.as_bytes());
        let table = header_table(&print(&path, id, false)).to_owned();
        assert_eq!(
            row_value(&table, "From").as_deref(),
            want,
            "{addr:?}: {table}"
        );
        assert!(!table.contains("yourbank.example"), "{addr:?}: {table}");
        // The reader's address, the oracle the issue names.
        let m = get_message(path.clone(), id, false).expect("message");
        let printed = row_value(&table, "From").unwrap_or_default();
        if m.from.email.is_empty() {
            assert!(
                !printed.contains('@') && !printed.contains("&lt;"),
                "{printed}"
            );
        } else {
            assert!(printed.contains(&m.from.email), "{printed}");
        }
    }
}

/// #2718: a To or Cc name that claims another organisation prints as the
/// address alone, in To and in Cc, as the rows drop a sender's: a printout
/// has no banner. A harmless name and a name equal to its address print as
/// before; a claim with no address leaves no entry. The reader's To and Cc
/// give the same names as the printout.
#[test]
fn print_drops_a_look_alike_recipient_name() {
    let claims = [
        "security@yourbank.example",
        "YourBank.Example.",
        "\u{202E}moc.elpmaxe@oec",
    ];
    for claim in claims {
        let (_dir, path, folder) = setup();
        let row = header(folder, 1, 1_795_593_600);
        let raw = format!(
            "From: Ana <ana@example.org>\r\n\
             To: \"{claim}\" <x@attacker.example>, Bob Jones <bob@example.org>\r\n\
             Cc: \"{claim}\" <y@attacker.example>, \"bob@example.org\" <bob@example.org>, \
             \"{claim}\" <no-at-sign>\r\n\
             Subject: Hi\r\nMIME-Version: 1.0\r\n\
             Content-Type: text/html; charset=utf-8\r\n\r\n<p>Body</p>\r\n"
        );
        let id = with_header_and_body(&path, &row, raw.as_bytes());
        let table = header_table(&print(&path, id, false)).to_owned();
        assert_eq!(
            row_value(&table, "To").as_deref(),
            Some("x@attacker.example, Bob Jones &lt;bob@example.org&gt;"),
            "{claim:?}: {table}"
        );
        assert_eq!(
            row_value(&table, "Cc").as_deref(),
            Some("y@attacker.example, bob@example.org &lt;bob@example.org&gt;, no-at-sign"),
            "{claim:?}: {table}"
        );
        assert!(
            !table.to_lowercase().contains("yourbank"),
            "{claim:?}: {table}"
        );
        assert!(!table.contains("elpmaxe"), "{claim:?}: {table}");
        // The reader names the same recipients the same way.
        let m = get_message(path.clone(), id, false).expect("message");
        let names = |l: &[MessageAddress]| l.iter().map(|a| a.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&m.to), ["", "Bob Jones"], "{claim:?}");
        assert_eq!(names(&m.cc), ["", "bob@example.org", ""], "{claim:?}");
    }
}

/// The printed header table alone.
fn header_table(doc: &str) -> &str {
    let start = doc.find("<table").expect("a header");
    let end = doc.find("</table>").expect("closed") + "</table>".len();
    doc.get(start..end).unwrap_or_default()
}

/// A downloaded message from `addr` whose stored and body From name is `name`.
fn from_message(path: &str, folder: FolderId, name: &str, addr: &str) -> i64 {
    let mut row = header(folder, 1, 1_795_593_600);
    row.from_name = Some(name.into());
    row.from_addr = Some(addr.into());
    let raw = format!(
        "From: \"{name}\" <{addr}>\r\nTo: Bob <bob@example.com>\r\nSubject: Hi\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Body</p>\r\n"
    );
    with_header_and_body(path, &row, raw.as_bytes())
}

/// #2676: `name`, a From name the reader keeps only beside its banner (one
/// that claims another organisation's address or domain), prints as the
/// address alone: the printout has no banner, so the name would stand
/// unchallenged. The list row shows the same.
fn assert_prints_the_address_alone(name: &str) {
    let (_dir, path, folder) = setup();
    let id = from_message(&path, folder, name, "x@attacker.example");
    let table = header_table(&print(&path, id, false)).to_owned();
    assert!(
        table.contains(
            "From</th><td dir=\"auto\" style=\"padding-block:0 2px\">x@attacker.example</td>"
        ),
        "{name:?}: {table}"
    );
    assert!(
        !table.to_lowercase().contains("yourbank.example") && !table.contains("elpmaxe"),
        "{name:?}: {table}"
    );
    let rows = crate::messages::list_messages(path.clone(), folder.0, 0, 10).expect("list");
    let row = rows.first().expect("one row");
    assert_eq!(
        (row.from_name.as_str(), row.from_addr.as_str()),
        ("", "x@attacker.example")
    );
}

#[test]
fn print_drops_a_name_claiming_another_address() {
    assert_prints_the_address_alone("security@yourbank.example");
}

#[test]
fn print_drops_a_name_claiming_another_domain() {
    assert_prints_the_address_alone("YourBank.Example.");
}

/// Shown as "ceo@example.com" once the override reverses it.
#[test]
fn print_drops_a_bidi_reversed_claim() {
    assert_prints_the_address_alone("\u{202E}moc.elpmaxe@oec");
}

/// #2676: a harmless name still prints with its address.
#[test]
fn print_keeps_a_harmless_sender_name() {
    let (_dir, path, folder) = setup();
    let id = from_message(&path, folder, "Alice Example", "alice@example.org");
    let table = header_table(&print(&path, id, false)).to_owned();
    assert!(
        table.contains("Alice Example &lt;alice@example.org&gt;"),
        "{table}"
    );
}

/// #2676: a look-alike name beside no usable address prints no name.
#[test]
fn print_drops_a_look_alike_name_with_no_address() {
    let (_dir, path, folder) = setup();
    let id = from_message(&path, folder, "security@yourbank.example", "no-at-sign");
    let table = header_table(&print(&path, id, false)).to_owned();
    assert!(!table.contains("yourbank"), "{table}");
}

/// #2676: a look-alike sender with its body not downloaded prints nothing, as before.
#[test]
fn print_of_a_look_alike_sender_without_a_body_is_none() {
    let (_dir, path, folder) = setup();
    let mut row = header(folder, 1, 1_000);
    row.from_name = Some("security@yourbank.example".into());
    row.from_addr = Some("x@attacker.example".into());
    let id = Store::open(&path)
        .expect("store")
        .upsert_message_header(&row)
        .expect("insert")
        .0;
    assert_eq!(
        print_document(path, id, false, labels()).expect("print"),
        None
    );
}

/// #2725 review: each To and Cc entry is checked as a sender name is, so a
/// header with more than [`MAX_SHOWN_RECIPIENTS`] of them shows the first
/// that many, on the reader and on the printout alike; the rest are left
/// out rather than stalling the open.
#[test]
fn reader_and_print_show_at_most_the_recipient_cap() {
    let (_dir, path, folder) = setup();
    let row = header(folder, 1, 1_795_593_600);
    let list = |who: &str| {
        (0..=MAX_SHOWN_RECIPIENTS)
            .map(|i| format!("{who}{i}@example.org"))
            .collect::<Vec<_>>()
            .join(",\r\n ")
    };
    let raw = format!(
        "From: Ana <ana@example.org>\r\nTo: {}\r\nCc: {}\r\nSubject: Hi\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Body</p>\r\n",
        list("to"),
        list("cc")
    );
    let id = with_header_and_body(&path, &row, raw.as_bytes());
    let m = get_message(path.clone(), id, false).expect("message");
    assert_eq!(m.to.len(), MAX_SHOWN_RECIPIENTS);
    assert_eq!(m.cc.len(), MAX_SHOWN_RECIPIENTS);
    let last = MAX_SHOWN_RECIPIENTS - 1;
    assert_eq!(m.to[last].email, format!("to{last}@example.org"));
    assert_eq!(m.cc[last].email, format!("cc{last}@example.org"));
    let table = header_table(&print(&path, id, false)).to_owned();
    for (label, who) in [("To", "to"), ("Cc", "cc")] {
        let value = row_value(&table, label).expect("a row");
        let shown: Vec<&str> = value.split(", ").collect();
        assert_eq!(shown.len(), MAX_SHOWN_RECIPIENTS, "{label}");
        assert_eq!(shown[last], format!("{who}{last}@example.org"), "{label}");
    }
}
